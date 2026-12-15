//! Narrow kubectl adapter: only the named run's Pod may be mutated.
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

pub const NAMESPACE: &str = "in-falcone-staging";
pub const LABEL: &str = "falcone.test/run";

pub fn kubectl(args: &[&str], input: Option<&Value>) -> Result<Value, String> {
    let mut command = Command::new("kubectl");
    command
        .args(["--request-timeout=20s", "--namespace", NAMESPACE])
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command
        .spawn()
        .map_err(|_| "UNVERIFIED: kubectl unavailable")?;
    if let Some(input) = input {
        child
            .stdin
            .take()
            .ok_or("kubectl stdin")?
            .write_all(input.to_string().as_bytes())
            .map_err(|_| "kubectl input")?;
    }
    let output = child.wait_with_output().map_err(|_| "kubectl wait")?;
    if !output.status.success() {
        return Err("UNVERIFIED: cluster operation unavailable or denied".into());
    }
    serde_json::from_slice(&output.stdout).map_err(|_| "invalid cluster response".into())
}

pub fn manifest(run: &str, image: &str) -> Value {
    let mut pod: Value = serde_json::from_str(include_str!(
        "../../qualification/manifests/leakage-recovery.json"
    ))
    .unwrap();
    pod["metadata"] = json!({"name":run,"namespace":NAMESPACE,"labels":{LABEL:run}});
    pod["spec"]["containers"][0]["image"] = image.into();
    let uid = 100_000 + u64::from(rand::random::<u32>() % 1_000_000);
    for key in ["runAsUser", "runAsGroup", "fsGroup"] {
        pod["spec"]["securityContext"][key] = uid.into();
    }
    pod
}

pub struct PodGuard {
    pub run: String,
    uid: String,
}
impl PodGuard {
    pub fn create(run: &str, image: &str) -> Result<Self, String> {
        let created = kubectl(
            &["create", "-f", "-", "-o", "json"],
            Some(&manifest(run, image)),
        )?;
        let uid = created["metadata"]["uid"]
            .as_str()
            .ok_or("pod UID absent")?
            .to_owned();
        Ok(Self {
            run: run.into(),
            uid,
        })
    }
    pub fn get(&self) -> Result<Value, String> {
        let pod = kubectl(&["get", "pod", &self.run, "-o", "json"], None)?;
        if pod["metadata"]["labels"][LABEL] != self.run || pod["metadata"]["uid"] != self.uid {
            return Err("pod ownership changed".into());
        }
        Ok(pod)
    }
    pub fn logs(&self) -> Result<String, String> {
        self.get()?;
        // Never forward raw logs; caller accepts only allow-listed numeric case results.
        let output = Command::new("kubectl")
            .args([
                "--request-timeout=20s",
                "-n",
                NAMESPACE,
                "logs",
                &self.run,
                "-c",
                "runner",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|_| "logs unavailable")?;
        if !output.status.success() {
            return Err("logs unavailable".into());
        }
        String::from_utf8(output.stdout).map_err(|_| "non-UTF8 logs".into())
    }
    pub fn close(&self) -> Result<(), String> {
        let observed = self.get()?;
        let version = observed["metadata"]["resourceVersion"]
            .as_str()
            .ok_or("pod resource version absent")?;
        // Also fence label changes between the ownership read and deletion.
        let body = json!({"apiVersion":"v1","kind":"DeleteOptions","preconditions":{"uid":self.uid,"resourceVersion":version}});
        kubectl(
            &[
                "delete",
                "--raw",
                &format!("/api/v1/namespaces/{NAMESPACE}/pods/{}", self.run),
                "-f",
                "-",
            ],
            Some(&body),
        )
        .map(drop)
    }
}
impl Drop for PodGuard {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// Only an explicit PodSecurity restricted violation counts as the negative admission control.
pub fn rejected_by_restricted_admission(pod: &Value) -> Result<bool, String> {
    let mut child = Command::new("kubectl")
        .args([
            "--request-timeout=20s",
            "-n",
            NAMESPACE,
            "create",
            "--dry-run=server",
            "-f",
            "-",
            "-o",
            "json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "admission unavailable")?;
    child
        .stdin
        .take()
        .ok_or("admission stdin")?
        .write_all(pod.to_string().as_bytes())
        .map_err(|_| "admission input")?;
    let output = child.wait_with_output().map_err(|_| "admission wait")?;
    admission_result(
        output.status.success(),
        &String::from_utf8_lossy(&output.stderr),
    )
}

fn admission_result(success: bool, stderr: &str) -> Result<bool, String> {
    if success {
        return Ok(false);
    }
    if stderr.contains("violates PodSecurity \"restricted") && stderr.contains("privileged") {
        Ok(true)
    } else {
        Err("UNVERIFIED: explicit restricted admission rejection not observed".into())
    }
}

#[test]
fn unrelated_forbidden_is_not_admission_evidence() {
    assert!(admission_result(false, "Forbidden: cannot create pods").is_err());
    assert!(
        admission_result(
            false,
            "violates PodSecurity \"restricted:latest\": privileged (container)"
        )
        .unwrap()
    );
    assert!(!admission_result(true, "").unwrap());
}
