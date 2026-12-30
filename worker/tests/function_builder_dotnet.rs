//! The preview .NET startup helpers have only guest-local state and share main's memory.
use wasmtime::{Engine, ExternType, Linker, Module, Store, StoreLimitsBuilder};

#[test]
fn dotnet_startup_helpers_share_memory_and_expose_no_host_authority() {
    let engine = Engine::default();
    let mut store = Store::new(&engine, StoreLimitsBuilder::new().memories(1).build());
    store.limiter(|limits| limits);
    let mut linker = Linker::new(&engine);
    let owner = Module::new(&engine, r#"(module (memory (export "memory") 1 1))"#).unwrap();
    let instance = linker.instantiate(&mut store, &owner).unwrap();
    let memory = instance.get_memory(&mut store, "memory").unwrap();
    linker.define(&mut store, "main", "memory", memory).unwrap();
    for (name, text) in [
        (
            "streams",
            include_str!("../function-builder/system-stubs/streams.wat"),
        ),
        (
            "poll",
            include_str!("../function-builder/system-stubs/poll.wat"),
        ),
        (
            "exit",
            include_str!("../function-builder/system-stubs/exit.wat"),
        ),
        (
            "error",
            include_str!("../function-builder/system-stubs/error.wat"),
        ),
        (
            "terminal-input",
            include_str!("../function-builder/system-stubs/terminal-input.wat"),
        ),
        (
            "terminal-output",
            include_str!("../function-builder/system-stubs/terminal-output.wat"),
        ),
        (
            "terminal-stdin",
            include_str!("../function-builder/system-stubs/terminal-stdin.wat"),
        ),
        (
            "terminal-stdout",
            include_str!("../function-builder/system-stubs/terminal-stdout.wat"),
        ),
        (
            "terminal-stderr",
            include_str!("../function-builder/system-stubs/terminal-stderr.wat"),
        ),
    ] {
        let module = Module::new(&engine, text).unwrap();
        for import in module.imports() {
            assert_eq!((import.module(), import.name()), ("main", "memory"));
            assert!(matches!(import.ty(), ExternType::Memory(_)));
        }
        let instance = linker.instantiate(&mut store, &module).unwrap();
        memory.write(&mut store, 64, &[255; 16]).unwrap();
        match name {
            "streams" => {
                let subscribe = instance
                    .get_typed_func::<i32, i32>(&mut store, "[method]output-stream.subscribe")
                    .unwrap();
                assert_eq!(subscribe.call(&mut store, 1).unwrap(), 1);
                instance
                    .get_typed_func::<(i32, i32), ()>(
                        &mut store,
                        "[method]output-stream.check-write",
                    )
                    .unwrap()
                    .call(&mut store, (1, 64))
                    .unwrap();
                assert_eq!(memory.data(&store)[64], 0);
                assert_eq!(&memory.data(&store)[72..80], &4096_u64.to_le_bytes());
                memory.write(&mut store, 64, &[255]).unwrap();
                instance
                    .get_typed_func::<(i32, i32, i32, i32), ()>(
                        &mut store,
                        "[method]output-stream.write",
                    )
                    .unwrap()
                    .call(&mut store, (1, 0, 0, 64))
                    .unwrap();
                assert_eq!(memory.data(&store)[64], 0);
            }
            "poll" => {
                instance
                    .get_typed_func::<i32, ()>(&mut store, "[method]pollable.block")
                    .unwrap()
                    .call(&mut store, 1)
                    .unwrap();
                instance
                    .get_typed_func::<i32, ()>(&mut store, "[resource-drop]pollable")
                    .unwrap()
                    .call(&mut store, 1)
                    .unwrap();
                assert!(
                    instance
                        .get_typed_func::<(i32, i32, i32), ()>(&mut store, "poll")
                        .unwrap()
                        .call(&mut store, (0, 0, 64))
                        .is_err()
                );
            }
            "exit" => assert!(
                instance
                    .get_typed_func::<i32, ()>(&mut store, "exit")
                    .unwrap()
                    .call(&mut store, 0)
                    .is_err()
            ),
            "error" | "terminal-input" | "terminal-output" => instance
                .get_typed_func::<i32, ()>(&mut store, &format!("[resource-drop]{name}"))
                .unwrap()
                .call(&mut store, 1)
                .unwrap(),
            _ => {
                instance
                    .get_typed_func::<i32, ()>(&mut store, &format!("get-{name}"))
                    .unwrap()
                    .call(&mut store, 64)
                    .unwrap();
                assert_eq!(memory.data(&store)[64], 0);
            }
        }
    }
}

#[test]
fn dotnet_libc_sleep_and_read_imports_resolve_to_guest_local_pollables() {
    let engine = Engine::default();
    let mut store = Store::new(&engine, StoreLimitsBuilder::new().memories(1).build());
    store.limiter(|limits| limits);
    let mut linker = Linker::new(&engine);
    let owner = Module::new(&engine, r#"(module (memory (export "memory") 1 1))"#).unwrap();
    let main = linker.instantiate(&mut store, &owner).unwrap();
    linker.instance(&mut store, "main", main).unwrap();
    // The monotonic clock reads the worker's clock interface; its subscriptions never wait.
    linker
        .func_wrap("falcone:host/clock@0.2.0", "now", |_: i32| -> i64 { 7 })
        .unwrap();
    for (name, text) in [
        (
            "wasi:clocks/monotonic-clock@0.2.0",
            include_str!("../function-builder/system-stubs/monotonic-clock.wat"),
        ),
        (
            "wasi:io/streams@0.2.0",
            include_str!("../function-builder/system-stubs/streams.wat"),
        ),
        (
            "wasi:io/poll@0.2.0",
            include_str!("../function-builder/system-stubs/poll.wat"),
        ),
    ] {
        let module = Module::new(&engine, text).unwrap();
        let instance = linker.instantiate(&mut store, &module).unwrap();
        linker.instance(&mut store, name, instance).unwrap();
    }
    // WASI SDK 29 libc nanosleep/clock_nanosleep/read signatures.
    // A consumer catches missing exports, unlike enumerating existing exports.
    let consumer = Module::new(&engine, r#"(module
        (import "wasi:clocks/monotonic-clock@0.2.0" "subscribe-duration" (func $duration (param i64) (result i32)))
        (import "wasi:clocks/monotonic-clock@0.2.0" "subscribe-instant" (func $instant (param i64) (result i32)))
        (import "wasi:io/streams@0.2.0" "[method]input-stream.subscribe" (func $input (param i32) (result i32)))
        (import "wasi:io/streams@0.2.0" "[method]input-stream.blocking-read" (func $read (param i32 i64 i32)))
        (import "wasi:io/poll@0.2.0" "[method]pollable.ready" (func $ready (param i32) (result i32)))
        (import "wasi:io/poll@0.2.0" "[resource-drop]pollable" (func $drop (param i32)))
        (func (export "check") (result i32)
            (call $drop (call $duration (i64.const 1000)))
            (call $drop (call $instant (i64.const 1000)))
            (call $read (i32.const 0) (i64.const 1) (i32.const 64))
            (call $ready (call $input (i32.const 0)))))"#).unwrap();
    let instance = linker.instantiate(&mut store, &consumer).unwrap();
    assert_eq!(
        instance
            .get_typed_func::<(), i32>(&mut store, "check")
            .unwrap()
            .call(&mut store, ())
            .unwrap(),
        1
    );
    let memory = main.get_memory(&mut store, "memory").unwrap();
    assert_eq!(memory.data(&store)[64], 1); // closed input, without host I/O
}
