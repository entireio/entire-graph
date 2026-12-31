"""Offline CLR, MSBuild and PowerShell references from isolated generated sources."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile

if __package__:
    from .check import check, environment
else:
    from check import check, environment

SDK = "mcr.microsoft.com/dotnet/sdk:8.0"
POWERSHELL = "mcr.microsoft.com/powershell:latest"
METHODS = """    static int east() { return 1; }
    static int west() { return 2; }
    static int pickup() { return east(); }
    static int deliver() { return west(); }
"""
SOURCES = {
    "C#": {"Courier.cs": "class Courier {\n" + METHODS + "}\n"},
    "Visual Basic .NET": {"Courier.vb": """Public Module Courier
    Public Function east() As Integer
        Return 1
    End Function
    Public Function west() As Integer
        Return 2
    End Function
    Public Function pickup() As Integer
        Return east()
    End Function
    Public Function deliver() As Integer
        Return west()
    End Function
End Module
"""},
    "F#": {"Courier.fs": """module Courier
let east () = 1
let west () = 2
let pickup () = east ()
let deliver () = west ()
"""},
    "Razor": {"Courier.razor": "@code {\n" + METHODS + "}\n"},
    "MSBuild Project": {
        "Main.csproj": """<Project>
  <ItemGroup>
    <ProjectReference Include="east/East.vbproj" />
    <ProjectReference Include="west/West.fsproj" />
  </ItemGroup>
</Project>
""",
        "east/East.vbproj": "<Project />\n",
        "west/West.fsproj": "<Project />\n",
    },
    "XAML": {
        "Courier.cs": """namespace Ui {
    public class Pad {
        public event System.Action Click;
        public event System.Action Loaded;
    }
    public partial class View {
        public void pickup() {}
        public void deliver() {}
    }
}
""",
        "View.xaml": """<ui:Pad xmlns:ui="clr-namespace:Ui"
        xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
        x:Class="Ui.View" Click="pickup" Loaded="deliver" />
""",
    },
    "PowerShell": {"Probe.ps1": """function Get-East { return 1 }
function Get-West { return 2 }
function Invoke-Pickup { Get-East }
function Invoke-Delivery { Get-West }
"""},
}

# The only executable input is this generated inspector. The CLR resolves
# metadata tokens from compiler-emitted methods. XAML uses a separate bounded
# exercise in delegate binding to CLR events, independent of WPF rendering.
INSPECTOR = r"""
using System;
using System.Linq;
using System.Reflection;
using System.Xml.Linq;

var assembly = Assembly.LoadFrom("/tmp/probe/bin/Debug/net8.0/Probe.dll");
if (args.Length == 1) {
    var element = XDocument.Load(args[0]).Root;
    var owner = assembly.GetType(element.Name.NamespaceName.Substring("clr-namespace:".Length)
                                 + "." + element.Name.LocalName, true);
    XNamespace x = "http://schemas.microsoft.com/winfx/2006/xaml";
    var view = Activator.CreateInstance(assembly.GetType(element.Attribute(x+"Class").Value, true));
    foreach (var item in owner.GetEvents()) {
        var listener = Delegate.CreateDelegate(item.EventHandlerType, view,
            element.Attribute(item.Name).Value, false, true);
        Console.WriteLine("View.xaml " + listener.Method.Name);
    }
    return;
}
var flags = BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.Static;
foreach (var method in assembly.GetTypes().SelectMany(t => t.GetMethods(flags))) {
    if (method.Name != "pickup" && method.Name != "deliver") continue;
    var il = method.GetMethodBody().GetILAsByteArray();
    // The fixture bodies contain one direct call. Reject unexpected
    // instructions instead of looking for opcode bytes inside operands.
    for (int i = 0; i < il.Length;) {
        switch (il[i++]) {
            case 0x00: case 0x06: case 0x0a: case 0x2a: break; // nop, ldloc.0, stloc.0, ret
            case 0x2b: i++; break; // br.s
            case 0x28: // call
                var target = method.Module.ResolveMethod(BitConverter.ToInt32(il, i));
                Console.WriteLine(method.Name + " " + target.Name);
                i += 4;
                break;
            default: throw new Exception("unexpected IL " + BitConverter.ToString(il));
        }
    }
}
"""

PS = """
$ErrorActionPreference = "Stop"
. /input/Probe.ps1
foreach ($owner in @('Invoke-Pickup', 'Invoke-Delivery')) {
    $method = Get-Command -CommandType Function -Name $owner
    $calls = $method.ScriptBlock.Ast.FindAll({
        param($node)
        $node -is [System.Management.Automation.Language.CommandAst]
    }, $true)
    foreach ($site in $calls) {
        $target = Get-Command -CommandType Function -Name $site.GetCommandName()
        "$($method.Name) $($target.Name)"
    }
}
"""


def container(folder, image, *cmd):
    return subprocess.run([
        "docker", "run", "--rm", "--pull=never", "--network", "none",
        "--mount", f"type=bind,source={folder},target=/input,readonly",
        "-e", "DOTNET_CLI_TELEMETRY_OPTOUT=1", "-e", "DOTNET_NOLOGO=1",
        "-e", "POWERSHELL_TELEMETRY_OPTOUT=1", "--entrypoint", cmd[0], image, *cmd[1:]],
        check=True, capture_output=True, timeout=150, text=True).stdout


def native(language, source):
    if language == "PowerShell":
        output = container(source, POWERSHELL, "pwsh", "-NoProfile", "-NonInteractive", "-Command", PS)
    elif language == "MSBuild Project":
        output = container(source, SDK, "dotnet", "msbuild", "/input/Main.csproj",
                           "-nologo", "-getItem:ProjectReference")
        return [("Main.csproj", f["Identity"]) for f in json.loads(output)["Items"]["ProjectReference"]]
    else:
        project = "Probe.csproj"
        sdk = "Microsoft.NET.Sdk"
        items = ""
        if language == "Visual Basic .NET":
            project = "Probe.vbproj"
        elif language == "F#":
            project = "Probe.fsproj"
            items = '<Compile Include="Courier.fs"/>'
        elif language == "Razor":
            sdk += ".Razor"
            items = '<FrameworkReference Include="Microsoft.AspNetCore.App"/>'
        target = '<TargetFramework>net8.0</TargetFramework><Optimize>false</Optimize>'
        lib = (f'<Project Sdk="{sdk}"><PropertyGroup>{target}</PropertyGroup>'
               f'<ItemGroup>{items}</ItemGroup></Project>')
        inspector = (f'<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup>{target}'
                     '<OutputType>Exe</OutputType></PropertyGroup><ItemGroup>'
                     '<FrameworkReference Include="Microsoft.AspNetCore.App"/></ItemGroup></Project>')
        arg = "/input/View.xaml" if language == "XAML" else ""
        output = container(source, SDK, "sh", "-ec", f"""
cd /tmp
mkdir probe inspector
cp /input/* probe/
echo '<configuration><packageSources><clear/></packageSources></configuration>' > NuGet.Config
echo '{lib}' > probe/{project}
echo '{inspector}' > inspector/Inspect.csproj
cat > inspector/Program.cs <<'CS'
{INSPECTOR}
CS
dotnet build probe/{project} -v:q -p:UseSharedCompilation=false >&2
dotnet build inspector/Inspect.csproj -v:q -p:UseSharedCompilation=false >&2
dotnet inspector/bin/Debug/net8.0/Inspect.dll {arg}
""")
    return [tuple(s.split()) for s in output.splitlines() if s]


def document_target(symbol):
    if symbol["language"] == "XAML" and symbol["kind"] == "document":
        return symbol["file_path"]
    if symbol["language"] == "C#" and symbol["kind"] == "method":
        return symbol["name"]
    if symbol["language"] == "MSBuild Project" and symbol["kind"] == "project":
        return symbol["file_path"]


def inspect(bin_dir, language):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        env = environment(bin_dir / "standalone-graph", root)
        project = root / "project"
        for name, text in SOURCES[language].items():
            source = project / name
            source.parent.mkdir(parents=True, exist_ok=True)
            source.write_text(text)
        expected = native(language, project)
        if len(expected) != 2 or len({b for _, b in expected}) != 2:
            raise ValueError(f"missing or ambiguous reference targets: {expected}")
        relation = "IMPORTS" if language == "MSBuild Project" else "CALLS"
        key = document_target if language in {"MSBuild Project", "XAML"} else None
        return check(bin_dir, root, env, language, "direct", expected, relation, key)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path.cwd())
    parser.add_argument("--language", action="append", choices=SOURCES)
    args = parser.parse_args()
    ok = True
    refs = {"XAML": "CLR event delegate binding (partial)",
            "PowerShell": "PowerShell command resolution", "MSBuild Project": "MSBuild ProjectReference"}
    for language in dict.fromkeys(args.language or SOURCES):
        row = dict(language=language, reference=refs.get(language, "CLR metadata tokens"), checks=[])
        try:
            result = inspect(args.bin_dir.resolve(), language)
            row["checks"].append(result)
            clean = result["ordered_match"] and result["old_correct"] and result["next_correct"]
            row["status"] = "pass" if clean else "difference"
        except (ValueError, OSError, subprocess.SubprocessError) as exc:
            row.update(status="error", error=str(exc)[:350])
            if isinstance(exc, subprocess.CalledProcessError):
                row["stderr"] = str(exc.stderr or "")[-1700:]
        print(json.dumps(row), flush=True)
        ok &= row["status"] == "pass"
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
