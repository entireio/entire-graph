"""Small source units with two competing declarations or document paths."""

from oracles import xaml

JS = """class East {
    static choose() { return 1; }
}
class West {
    static choose() { return 2; }
}
export function pickup() { return East.choose(); }
export function deliver() { return West.choose(); }
"""
JAVA = """class East {
    public static int choose() { return 1; }
}
class West {
    public static int choose() { return 2; }
}
class Courier {
    public static int pickup() { return East.choose(); }
    public static int deliver() { return West.choose(); }
}
"""
OBJECTS = """object East {
    fun choose(): Int { return 1 }
}
object West {
    fun choose(): Int { return 2 }
}
fun pickup(): Int { return East.choose() }
fun deliver(): Int { return West.choose() }
"""
VB = """Public Class East
    Public Shared Function choose() As Integer
        Return 1
    End Function
End Class
Public Class West
    Public Shared Function choose() As Integer
        Return 2
    End Function
End Class
Public Module Courier
    Public Function pickup() As Integer
        Return East.choose()
    End Function
    Public Function deliver() As Integer
        Return West.choose()
    End Function
End Module
"""
FS = """module Courier
module East =
    let choose () = 1
module West =
    let choose () = 2
let pickup () = East.choose ()
let deliver () = West.choose ()
"""
GO = """package fleet

type East struct{}
func (East) choose() int { return 1 }
type West struct{}
func (West) choose() int { return 2 }

func pickup() int { return (East{}).choose() }
func deliver() int { return (West{}).choose() }
"""
PYTHON = """class East:
    @staticmethod
    def choose():
        return East.choose.__qualname__
class West:
    @staticmethod
    def choose():
        return West.choose.__qualname__
def pickup():
    return East.choose()
def deliver():
    return West.choose()
"""
RUBY = """class East
  def self.choose
    name + '.' + __method__.to_s
  end
end
class West
  def self.choose
    name + '.' + __method__.to_s
  end
end
def pickup
  East.choose()
end
def deliver
  West.choose()
end
"""
PHP = """<?php
class East {
    public static function choose() { return __METHOD__; }
}
class West {
    public static function choose() { return __METHOD__; }
}
function pickup() { return East::choose(); }
function deliver() { return West::choose(); }
"""
EJS = """<%
class East {
    static choose() { return this.name + '.' + this.choose.name; }
}
class West {
    static choose() { return this.name + '.' + this.choose.name; }
}
function pickup() { return East.choose(); }
function deliver() { return West.choose(); }
%>
<%= pickup.name %> <%= pickup() %>
<%= deliver.name %> <%= deliver() %>
"""
MSBUILD = """<Project>
  <ItemGroup>
    <ProjectReference Include="east/Shared.csproj" />
    <ProjectReference Include="west/Shared.csproj" />
  </ItemGroup>
</Project>
"""
SOURCES = {
    "Java": {"Courier.java": JAVA},
    "Groovy": {
        "Courier.groovy": JAVA.replace(
            "class Courier", "@groovy.transform.CompileStatic\nclass Courier"
        )
    },
    "Kotlin": {"Probe.kt": OBJECTS},
    "C#": {"Courier.cs": JAVA},
    "Razor": {
        "Courier.razor": "@code {\n"
        + JAVA.replace("class Courier {\n", "").rsplit("}", 1)[0]
        + "}\n"
    },
    "F#": {"Courier.fs": FS},
    "Visual Basic .NET": {"Courier.vb": VB},
    "XAML": {
        "Window.csproj": xaml.PROJECT,
        "View.xaml": xaml.VIEW.format(handler="OnDelivery"),
        "View.xaml.cs": xaml.CODE
        + xaml.CODE[xaml.CODE.index("namespace Ui") :].replace(
            "class View", "class Decoy"
        ),
    },
    "MSBuild Project": {
        "Main.csproj": MSBUILD,
        **{d + "/Shared.csproj": "<Project />\n" for d in ("east", "west", "unused")},
    },
    "JavaScript": {"Probe.js": JS},
    "TypeScript": {"Probe.ts": JS.replace("choose() {", "choose(): number {")},
    "Vue": {"Probe.vue": "<template><p/></template>\n<script>\n" + JS + "</script>\n"},
    "Astro": {"Probe.astro": "---\n" + JS + "---\n<p/>\n"},
    "Svelte": {"Probe.svelte": "<script module>\n" + JS + "</script>\n"},
    "EJS": {"Probe.ejs": EJS},
    "Ruby": {"probe.rb": RUBY},
    "PHP": {"Probe.php": PHP},
    "Go": {"main.go": GO},
    "Python": {"probe.py": PYTHON},
    "Liquid": {
        "templates/home.liquid": "{% render 'east' %}\n{% render 'west' %}\n",
        **{
            p + "/" + n + ".liquid": n + "\n"
            for p in ("snippets", "templates")
            for n in ("east", "west")
        },
    },
    "Blade": {
        "views/home.blade.php": "@include('east')\n@include('west')\n",
        **{
            p + "/" + n + ".blade.php": n + "\n"
            for p in ("views", "other")
            for n in ("east", "west")
        },
    },
}


def instances():
    """Reuse competing declarations through fresh local receivers."""
    snippets = {}
    scripts = {"TypeScript", "JavaScript", "Svelte", "Vue", "Astro", "EJS"}
    for language, files in SOURCES.items():
        if len(files) != 1 or language == "F#":
            continue
        path, text = next(iter(files.items()))
        if language in scripts:
            text = text.replace("static choose(", "choose(").replace(
                "this.name +", "this.constructor.name +"
            )
            assignment = "const receiver = new {owner}(); return receiver.choose()"
        elif language in {"Java", "Groovy", "C#", "Razor"}:
            text = text.replace("static int choose(", "int choose(")
            assignment = "{owner} receiver = new {owner}(); return receiver.choose()"
        elif language == "Kotlin":
            text = text.replace("object ", "class ")
            assignment = "val receiver = {owner}(); return receiver.choose()"
        elif language == "Visual Basic .NET":
            text = text.replace("Shared ", "").replace("Return ", "return ")
            assignment = (
                "Dim receiver As New {owner}()\n        Return receiver.choose()"
            )
        elif language == "Go":
            text = text.replace("(East{})", "East").replace("(West{})", "West")
            assignment = "receiver := {owner}{{}}; return receiver.choose()"
        elif language == "PHP":
            text = text.replace("static function", "function").replace("::", ".")
            assignment = "$receiver = new {owner}(); return $receiver->choose()"
        elif language == "Ruby":
            text = text.replace("def self.choose", "def choose").replace(
                "    name +", "    self.class.name +"
            )
            text = text.replace("  East.choose()", "  return East.choose()").replace(
                "  West.choose()", "  return West.choose()"
            )
            assignment = "receiver = {owner}.new\n  receiver.choose()"
        elif language == "Python":
            text = text.replace("    @staticmethod\n", "").replace(
                "def choose():", "def choose(self):"
            )
            assignment = "receiver = {owner}()\n    return receiver.choose()"
        else:
            continue
        for owner in ("East", "West"):
            assert text.count(f"return {owner}.choose()") == 1
            text = text.replace(
                f"return {owner}.choose()", assignment.format(owner=owner)
            )
        snippets[language] = {path: text}
    return snippets
