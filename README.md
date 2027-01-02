# Hopium-CLI

The standalone command-line frontend for [Hopium-core](https://github.com/SirTaiko/Hopium-core). Hopium-CLI loads and validates the existing JSON format, configures logging and the optional local gRPC service, and controls the embedded engine.

[JSON schema](doc/config.schema.json) · [Examples](examples/) · [Russian guide](doc/guide.md) · [Dependencies](doc/dependencies.tsv)

## Build

Place the two checkouts side by side. The [manifest](Cargo.toml) uses the Hopium-core library and its local patches for htrio-quinn, htrio-quinn-proto and shaped-rustls. Cargo fetches Hopium-netstack at the Git revision pinned in Hopium-core.

```text
code/
├── Hopium-CLI/
└── Hopium-core/    (matching revision below)
```

This release configuration was verified with [Hopium-core 463b4a6ae4ff](https://github.com/SirTaiko/Hopium-core/commit/463b4a6ae4ff819d2ae1796b4920561f8a5501331de555cef43b234b47d4388e).
Use htrio-quinn 0.11.21, htrio-quinn-proto 0.11.28 and shaped-rustls 0.23.4600
from that sibling checkout. The registry rustls pin for HY2 differs from the
server-side REALITY dependency.

Use the [pinned Rust toolchain](rust-toolchain.toml), C/C++ tools and CMake.
Run the following in `Hopium-CLI`. To verify the local dependency graph for
default, server, client and expanded HY2 builds, run `python3 tests/check_quinn_proto.py`.

```sh
cargo build --release --locked
./target/release/hopium-cli version
./target/release/hopium-cli check -c examples/local-proxy.json
./target/release/hopium-cli run -c examples/local-proxy.json
```

This example accepts HTTP and SOCKS5 on `127.0.0.1:1080`, connects directly to destinations and leaves system routes unchanged. Press Ctrl+C to stop it. On Windows the binary is `target\release\hopium-cli.exe`. TUN mode on Windows requires Wintun.

### Optional Vision relay workers on Linux

For a busy Vision proxy, reserve part of the existing Tokio worker budget for large Vision TCP transfers. Try the setting on a representative workload before using it in production.

~~~sh
TOKIO_WORKER_THREADS=6 ./target/release/hopium-cli run --vision-relay-workers 2 -c config.json
~~~

This runs four primary workers and two relay workers. After 256 KiB across both directions, the next suspension of an eligible relay lets it continue on the second runtime. New connections and short requests stay on the primary runtime. Without the flag the CLI uses a single runtime as before.

The value must be positive and smaller than the total worker count. Set the total explicitly for reproducible measurements. Without an override, the client uses at most two workers and the server uses the available parallelism. The flag is valid only for `run` on Linux. It persists across configuration reloads. Changing the split requires restarting the process.

This is a workload-specific trade-off. Reserving too few workers for long transfers can reduce throughput. Reserving too many can slow down setup, HY2 and other traffic on the primary runtime. Compare both directions, per-user delivery, queued data and tail latency under the same load.

## Migrating from the combined executable

Point the launcher at `hopium-cli`. Keep the working directory, JSON files and command-line arguments. The CLI accepts the same supported subset of sing-box settings and Hopium extensions as the combined executable. The [schema](doc/config.schema.json) defines the supported fields.

| Command | Behavior |
| --- | --- |
| `check` | Check the schema, references, local certificates and rule-set files without starting the proxy. |
| `format` | Print the merged JSON, **including any credentials**, to standard output. |
| `run` | Start listeners, handle shutdown and process reloads. |
| `version` | Print the program name and version. Add `--name` for the version number alone. |

The default file is `config.json`. Use `-c FILE` for a file, `-C DIR` to merge JSON files, and `-D DIR` to set the working directory for relative paths. Inputs are sorted by path. Arrays append, objects merge recursively and the first scalar wins. The total input limit is 4 MiB. On Unix, send SIGHUP to reload. A rejected change or a change requiring a restart leaves the previous revision active.

This revision requires the matching Hopium-core intake API. For local review use the two `codex/hy2-queues-20270102-f2JD3o` worktrees side by side. On Linux the optional [parallel UDP reader group](doc/guide.md#параллельное-чтение-udp-на-linux) is disabled by default.

The [Hysteria2 client](examples/client.json) and [server](examples/server.json) form a local tunnel over UDP port 18443. Follow the [certificate setup](doc/guide.md#локальная-пара-hysteria2) or run the loopback test below.

## Features and tests

Defaults enable `client`, `server` and `cli-api`. To build without the management service, run `cargo build --release --locked --no-default-features --features client,server`. The runtime profile is independent of Cargo features and defaults to `client`. The server example explicitly requests the server profile.

```sh
cargo test --locked
python3 tests/generated_profiles.py --core target/release/hopium-cli
python3 tests/server_example.py target/release/hopium-cli
```

The last command needs Linux, OpenSSL, curl and free loopback ports 1080 and 18443. The optional interoperability test uses a separate upstream sing-box executable.

```sh
SING_BOX_BIN=/path/to/sing-box cargo test --locked --test hysteria_interop -- --ignored
```

## License

Available under the [MIT License](LICENSE-MIT) or [Apache License 2.0](LICENSE-APACHE). See the [dependency list](doc/dependencies.tsv) and the engine's [third-party notices](../Hopium-core/doc/licenses.md).
