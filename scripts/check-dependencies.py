"""检查各模块的依赖方向：只能依赖下表列出的模块，所有模块都可以使用 model。"""

import json
import subprocess
import sys

ALLOWED = {
    "app": {
        "ui", "visual", "player", "karaoke", "lyrics", "library", "catalog",
        "source", "remote", "store", "net", "platform",
    },
    "ui": {"player", "library", "catalog", "source", "remote", "visual", "lyrics", "store", "karaoke"},
    "player": {"catalog", "source", "lyrics", "store", "net", "platform"},
    "karaoke": {"player", "lyrics", "store", "platform"},
    "library": {"catalog", "store"},
    "remote": set(),
    "catalog": {"source", "net", "store"},
    "source": {"net", "store", "platform"},
    "visual": {"lyrics"},
    "net": set(),
    "store": set(),
    "platform": set(),
    "lyrics": set(),
    "model": set(),
}

metadata = json.loads(
    subprocess.run(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
        check=True, capture_output=True, text=True,
    ).stdout
)
packages = {package["name"]: package for package in metadata["packages"]}
problems = []
for name, package in packages.items():
    if name not in ALLOWED:
        problems.append(f"{name} 不在模块清单中")
        continue
    allowed = ALLOWED[name] | ({"model"} if name != "model" else set())
    used = {dependency["name"] for dependency in package["dependencies"] if dependency.get("path")}
    problems += [f"{name} 不能依赖 {other}" for other in sorted(used - allowed)]

if problems:
    sys.exit("依赖方向不符合约定：\n" + "\n".join(problems))
