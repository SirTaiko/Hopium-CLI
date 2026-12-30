"""Verify the locked QUIC and shaped TLS graph from the consuming workspace."""
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
VENDOR = ROOT.parent / "Hopium-core" / "vendor"
PATCHES = {
    "htrio-quinn": "0.11.21",
    "htrio-quinn-proto": "0.11.28",
    "shaped-rustls": "0.23.4600",
}
EDGES = {
    "hopium-hysteria2": ("htrio-quinn", "htrio-quinn-proto", "htrio-h3-quinn"),
    "htrio-quinn": ("htrio-quinn-proto", "htrio-quinn-udp"),
    "htrio-h3-quinn": ("htrio-quinn", "htrio-h3"),
    "hopium-core": ("shaped-rustls",),
    "xray-transport": ("shaped-rustls",),
}


def check(*features):
    graph = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", *features], cwd=ROOT,
    ))
    nodes = {n["id"]: n for n in graph["resolve"]["nodes"]}

    def unique(name):
        matches = [p for p in graph["packages"] if p["name"] == name and p["id"] in nodes]
        if len(matches) != 1:
            raise SystemExit(f"Expected a single {name}, got {[p['id'] for p in matches]}")
        return matches[0]

    for name, version in PATCHES.items():
        package = unique(name)
        manifest = VENDOR / name / "Cargo.toml"
        if (package["version"] != version or package["source"] is not None
                or Path(package["manifest_path"]).resolve() != manifest.resolve(strict=True)):
            raise SystemExit(f"Expected local {name} {version}, got {package['id']}")
    for name, dependencies in EDGES.items():
        node = nodes[unique(name)["id"]]
        for dependency in dependencies:
            package_id = unique(dependency)["id"]
            if package_id not in node["dependencies"]:
                raise SystemExit(f"{name} does not use {package_id}")
            print(" ".join(features) or "default", name, "->", package_id)


if __name__ == "__main__":
    check()
    check("--no-default-features", "--features", "server")
    check("--no-default-features", "--features", "client")
    check("--features", "hopium-core/hysteria2-client-pool")
