//! Guest-local startup stand-ins share the Go memory and expose no ambient authority.
use wasmtime::{Engine, ExternType, Linker, Module, Store, StoreLimitsBuilder, Val};

#[test]
fn startup_stand_ins_share_one_memory_and_answer_deterministically() {
    let engine = Engine::default();
    let mut store = Store::new(&engine, StoreLimitsBuilder::new().memories(1).build());
    store.limiter(|limits| limits);
    let mut linker = Linker::new(&engine);
    let owner = Module::new(&engine, r#"(module (memory (export "memory") 1 1))"#).unwrap();
    let instance = linker.instantiate(&mut store, &owner).unwrap();
    let memory = instance.get_memory(&mut store, "memory").unwrap();
    linker.define(&mut store, "main", "memory", memory).unwrap();
    linker
        .func_wrap("falcone:host/clock@0.2.0", "now", |kind: i32| -> i64 {
            match kind {
                0 => 1_798_633_800_123, // utc
                1 => 7,                 // steady
                _ => panic!("unknown clock kind {kind}"),
            }
        })
        .unwrap();
    for (name, text) in [
        (
            "environment",
            include_str!("../function-builder/system-stubs/environment.wat"),
        ),
        (
            "wall-clock",
            include_str!("../function-builder/system-stubs/wall-clock.wat"),
        ),
        (
            "monotonic-clock",
            include_str!("../function-builder/system-stubs/monotonic-clock.wat"),
        ),
        (
            "stdin",
            include_str!("../function-builder/system-stubs/stdin.wat"),
        ),
        (
            "stdout",
            include_str!("../function-builder/system-stubs/stdout.wat"),
        ),
        (
            "stderr",
            include_str!("../function-builder/system-stubs/stderr.wat"),
        ),
        (
            "preopens",
            include_str!("../function-builder/system-stubs/preopens.wat"),
        ),
        (
            "streams",
            include_str!("../function-builder/system-stubs/streams.wat"),
        ),
        (
            "filesystem",
            include_str!("../function-builder/system-stubs/filesystem.wat"),
        ),
    ] {
        let module = Module::new(&engine, text).unwrap();
        // Each takes at most the shared memory; the two clocks also read the worker's one
        // clock interface, stood in for here by fixed readings.
        for import in module.imports() {
            if (import.module(), import.name()) == ("falcone:host/clock@0.2.0", "now") {
                assert!(matches!(name, "wall-clock" | "monotonic-clock"));
                assert!(matches!(import.ty(), ExternType::Func(_)));
            } else {
                assert_eq!((import.module(), import.name()), ("main", "memory"));
                assert!(matches!(import.ty(), ExternType::Memory(_)));
            }
        }
        let instance = linker.instantiate(&mut store, &module).unwrap();
        memory.write(&mut store, 64, &[255; 16]).unwrap();
        match name {
            "environment" | "preopens" => {
                let functions: &[&str] = if name == "environment" {
                    &["get-environment", "get-arguments"]
                } else {
                    &["get-directories"]
                };
                for function in functions {
                    let call = instance
                        .get_typed_func::<i32, ()>(&mut store, function)
                        .unwrap();
                    call.call(&mut store, 64).unwrap();
                    assert_eq!(&memory.data(&store)[64..72], &[0; 8]);
                }
                if name == "environment" {
                    instance
                        .get_typed_func::<i32, ()>(&mut store, "initial-cwd")
                        .unwrap()
                        .call(&mut store, 64)
                        .unwrap();
                    assert_eq!(memory.data(&store)[64], 0);
                }
            }
            "wall-clock" => {
                instance
                    .get_typed_func::<i32, ()>(&mut store, "now")
                    .unwrap()
                    .call(&mut store, 64)
                    .unwrap();
                assert_eq!(
                    &memory.data(&store)[64..72],
                    &1_798_633_800_u64.to_le_bytes()
                );
                assert_eq!(&memory.data(&store)[72..76], &123_000_000_u32.to_le_bytes());
            }
            "monotonic-clock" => {
                let now = instance
                    .get_typed_func::<(), i64>(&mut store, "now")
                    .unwrap();
                assert_eq!(now.call(&mut store, ()).unwrap(), 7_000_000);
            }
            "stdin" | "stdout" | "stderr" => {
                assert_eq!(
                    instance
                        .get_typed_func::<(), i32>(&mut store, &format!("get-{name}"))
                        .unwrap()
                        .call(&mut store, ())
                        .unwrap(),
                    1
                );
            }
            "streams" => {
                instance
                    .get_typed_func::<(i32, i64, i32), ()>(
                        &mut store,
                        "[method]input-stream.blocking-read",
                    )
                    .unwrap()
                    .call(&mut store, (1, 100, 64))
                    .unwrap();
                assert_eq!(memory.data(&store)[64], 1); // err
                assert_eq!(memory.data(&store)[68], 1); // closed
                instance
                    .get_typed_func::<(i32, i32, i32, i32), ()>(
                        &mut store,
                        "[method]output-stream.blocking-write-and-flush",
                    )
                    .unwrap()
                    .call(&mut store, (1, 0, 0, 64))
                    .unwrap();
                assert_eq!(memory.data(&store)[64], 0); // ok
                instance
                    .get_typed_func::<(i32, i32), ()>(
                        &mut store,
                        "[method]output-stream.blocking-flush",
                    )
                    .unwrap()
                    .call(&mut store, (1, 64))
                    .unwrap();
                assert_eq!(memory.data(&store)[64], 0);
                for resource in ["input-stream", "output-stream"] {
                    instance
                        .get_typed_func::<i32, ()>(
                            &mut store,
                            &format!("[resource-drop]{resource}"),
                        )
                        .unwrap()
                        .call(&mut store, 1)
                        .unwrap();
                }
            }
            "filesystem" => {
                let functions: Vec<_> = instance
                    .exports(&mut store)
                    .map(|export| export.into_func().unwrap())
                    .collect();
                for function in functions {
                    let params: Vec<_> = function
                        .ty(&store)
                        .params()
                        .map(|ty| Val::default_for_ty(&ty).unwrap())
                        .collect();
                    assert!(function.call(&mut store, &params, &mut []).is_err());
                }
            }
            _ => unreachable!(),
        }
    }
    // The limit stayed at one memory throughout; stand-ins allocated no additional memory.
    assert!(linker.instantiate(&mut store, &owner).is_err());
}
