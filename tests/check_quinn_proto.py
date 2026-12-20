"""Verify the locked QUIC graph from the consuming workspace."""
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
PROTO = ROOT.parent / "Hopium-core/vendor/htrio-quinn-proto/Cargo.toml"


def check(*features):
    graph = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", *features], cwd=ROOT,
    ))
    packages = graph["packages"]
    [proto] = [p for p in packages if p["name"] == "htrio-quinn-proto"]
    if (proto["version"] != "0.11.26" or proto["source"] is not None
            or Path(proto["manifest_path"]).resolve() != PROTO.resolve(strict=True)):
        raise SystemExit(f"Expected local htrio-quinn-proto 0.11.26, got {proto['id']}")
    nodes = {n["id"]: n for n in graph["resolve"]["nodes"]}
    for name in ("hopium-hysteria2", "htrio-quinn"):
        [consumer] = [p for p in packages if p["name"] == name]
        if proto["id"] not in nodes[consumer["id"]]["dependencies"]:
            raise SystemExit(f"{name} does not use {proto['id']}")
        print(" ".join(features) or "default", name, "->", proto["id"])


if __name__ == "__main__":
    check()
    check("--no-default-features", "--features", "server")
