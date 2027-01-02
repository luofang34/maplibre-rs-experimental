# Debugging

## Logs

`maplibre-demo` writes its log to standard error at the level `info`. `RUST_LOG` selects another level,
for everything or for one crate:

```bash
RUST_LOG=maplibre=debug cargo run -p maplibre-demo
```

Release builds contain warnings and errors only, whatever `RUST_LOG` says.

## GPU debugging

On Windows and Linux, [RenderDoc](https://renderdoc.org/) captures the frames of the demo.

## Frame profiling

The `trace` feature sends the spans of the renderer to the profiler
[Tracy](https://github.com/wolfpld/tracy). The host turns it on with
`maplibre::platform::trace::enable_tracing()` before it installs a `tracing` subscriber of its own: a
process has only one, and the call changes nothing when there is one already. `maplibre-demo` installs
the subscriber for its log first, so its own `trace` feature sends no spans to Tracy. Use a debug build,
because release builds leave the spans out.

Tracy and its Rust client must fit together. The
[version table](https://github.com/nagisa/rust_tracy_client#version-support-table) of the client says
which Tracy belongs to the version of `tracing-tracy` in the workspace's `Cargo.toml`.
