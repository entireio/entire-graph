"""Compile a synthetic WPF view and inspect its generated event subscriptions."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import tempfile

if __package__:
    from .check import check, environment
    from .dotnet import container, document_target
else:
    from check import check, environment
    from dotnet import container, document_target

PROJECT = """<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <TargetFramework>net8.0-windows</TargetFramework>
    <EnableWindowsTargeting>true</EnableWindowsTargeting>
    <UseWPF>true</UseWPF>
  </PropertyGroup>
</Project>
"""
VIEW = """<Window x:Class="Ui.View"
        xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
        xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml">
    <Button Click="{handler}" Loaded="OnLoaded" />
</Window>
"""
CODE = """using System.Windows;
namespace Ui
{
    public partial class View : Window
    {
        private void OnPickup(object sender, RoutedEventArgs e) {}
        private void OnDelivery(object sender, RoutedEventArgs e) {}
        private void OnLoaded(object sender, RoutedEventArgs e) {}
    }
}
"""
# Use an image with the matching Microsoft.WindowsDesktop.App.Ref targeting
# pack preinstalled. Restore has no feeds and the container has no network.
BUILD = """
mkdir /tmp/window
cd /tmp/window
cp /input/* .
echo '<configuration><packageSources><clear/></packageSources></configuration>' > NuGet.Config
dotnet build Window.csproj --nologo -v:q -p:UseSharedCompilation=false >&2
test -s bin/Debug/net8.0-windows/Window.dll
test -s obj/Debug/net8.0-windows/View.baml
cat obj/Debug/net8.0-windows/View.g.cs
"""


def inspect(bin_dir, image, handler):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        env = environment(bin_dir / "standalone-graph", root)
        project = root / "project"
        project.mkdir()
        (project / "Window.csproj").write_text(PROJECT)
        (project / "View.xaml").write_text(VIEW.format(handler=handler))
        (project / "View.xaml.cs").write_text(CODE)
        generated = container(project, image, "sh", "-ec", BUILD)
        if "IComponentConnector.Connect" not in generated:
            raise ValueError("missing WPF component connector")
        bindings = re.findall(r"\.(\w+)\s*\+=\s*new\s+[\w.]+\s*\(\s*this\.(\w+)\s*\)", generated)
        if len(bindings) != 2 or {event for event, _ in bindings} != {"Click", "Loaded"}:
            raise ValueError(f"unexpected WPF subscriptions: {bindings}")
        expected = [("View.xaml", target) for _, target in bindings]
        result = check(bin_dir, root, env, "XAML", handler, expected, symbol_key=document_target)
        result["subscriptions"] = dict(bindings)
        result["connector"] = [line.strip() for line in generated.splitlines() if "+=" in line]
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path.cwd())
    parser.add_argument("--image", required=True, help="local .NET 8 SDK with WindowsDesktop targeting pack")
    args = parser.parse_args()
    row = dict(language="XAML", reference="WPF markup compiler and generated C# connector", checks=[])
    try:
        for handler in ("OnPickup", "OnDelivery"):
            row["checks"].append(inspect(args.bin_dir.resolve(), args.image, handler))
        clean = all(c["ordered_match"] and c["old_correct"] and c["next_correct"] for c in row["checks"])
        row["status"] = "pass" if clean else "difference"
    except (ValueError, OSError, subprocess.SubprocessError) as exc:
        row.update(status="error", error=str(exc)[:160])
        if isinstance(exc, subprocess.CalledProcessError):
            row["stderr"] = str(exc.stderr or "")[-1800:]
    print(json.dumps(row))
    return int(row["status"] != "pass")


if __name__ == "__main__":
    raise SystemExit(main())
