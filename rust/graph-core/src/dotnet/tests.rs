use super::*;

fn scan(files: &[(&str, &str, &str)]) -> (Inventory, Vec<Relation>) {
    let mut inv = Inventory {
        full: true,
        files: files
            .iter()
            .map(|&(path, language, src)| File {
                id: format!("file:{path}"),
                path: path.into(),
                language: language.into(),
                content: src.into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    let mut edges = Vec::new();
    resolve(&inv, &mut |r| edges.push(r));
    (inv, edges)
}

#[test]
fn vb_case_aliases_receivers_and_shadowing() {
    let (inv, edges) = scan(&[
        (
            "main.vb",
            VB,
            r#"Imports Services, AliasForTools = Services.Tools
Module User
    Public Sub Run(w As Worker)
        Dim s = "w.Ignore()"
        ' w.Ignore()
        REM w.Ignore()
        aliasfortools.Save()
        w.work()
        Call helper
        Unknown.Work()
        w.Busy()
    End Sub
End Module"#,
        ),
        (
            "lib.vb",
            VB,
            r#"Namespace Services
    Public Module Tools
        Sub Save()
        End Sub
        Sub Helper()
        End Sub
    End Module
    Public Class Worker
        Public Sub Ignore()
        End Sub
        Public Sub Work()
        End Sub
        Public Sub Busy()
        End Sub
        Public Sub Busy(i As Integer)
        End Sub
    End Class
End Namespace"#,
        ),
    ]);
    assert!(inv.failures.is_empty());
    let calls: Vec<_> = edges
        .iter()
        .filter(|r| r.kind == "CALLS")
        .map(|r| {
            (
                r.to_id.rsplit(':').next().unwrap(),
                r.evidence[0].start_line,
            )
        })
        .collect();
    assert_eq!(
        calls,
        [
            ("Services.Tools.Save", 7),
            ("Services.Worker.Work", 8),
            ("Services.Tools.Helper", 9)
        ]
    );
}

#[test]
fn vb_locals_shadow_type_names_even_without_a_known_initializer() {
    let src = r#"Imports SinkType = Services.Other
Class Logger
    Public Shared Sub Write()
    End Sub
End Class
Class Host
    Sub Copy(sink As SinkType)
        Dim one = sink, LOGGER = one
        Logger.Write()
    End Sub
    Sub Direct(sink As Services.Other)
        Dim Logger = sink : Call logger.Write
    End Sub
    Sub Unknown()
        Dim value = Fetch(1, 2), Logger = Fetch()
        Logger.Write()
    End Sub
    Sub Multiline(sink As SinkType)
        Dim first = Fetch(1, 2),
            Logger =
                sink
        Logger.Write()
    End Sub
    Sub MultilineUnknown()
        Dim Logger = Fetch(
            1, 2)
        Logger.Write()
    End Sub
    Sub Empty()
        Dim Logger
        Logger.Write 1
    End Sub
    Sub Untyped(Logger, sink As SinkType)
        Logger.Write()
    End Sub
    Sub Grouped()
        Dim Logger, peer As SinkType
        Logger.Write()
    End Sub
    Sub Expression(sink As SinkType)
        Dim Logger = sink.Result()
        Logger.Write()
    End Sub
    Sub Branch()
        For Each Logger As SinkType In values
            Logger.Write()
        Next
        Logger.Write()
    End Sub
    Sub AliasShadow()
        Dim SinkType = Nothing
        SinkType.Write()
    End Sub
    Sub Scoped(sink As SinkType)
        If True Then
            Dim Logger = sink
            Logger.Write()
        Else
            Dim Logger = Nothing
            Logger.Write()
        End If
        Logger.Write()
    End Sub
    Sub Parameter(Logger As SinkType)
        Dim local As New Logger()
        Logger.Write()
        local.Write()
    End Sub
    Sub Nested(sink As SinkType)
        Dim job = Sub()
            Dim Logger = sink
            Logger.Write()
        End Sub
        Logger.Write()
    End Sub
    Sub Sibling()
        Logger.Write()
    End Sub
End Class"#;
    let lib =
        "Namespace Services\nClass Other\nPublic Sub Write()\nEnd Sub\nEnd Class\nEnd Namespace";
    for reverse in [false, true] {
        let mut files = [("host.vb", VB, src), ("other.vb", VB, lib)];
        if reverse {
            files.reverse();
        }
        let (mut inv, _) = scan(&files);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        for full in [false, true] {
            inv.full = full;
            let mut actual = Vec::new();
            resolve(&inv, &mut |r| {
                if matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS") {
                    actual.push(format!(
                        "{} {} {}",
                        r.from_id.rsplit(':').next().unwrap(),
                        r.kind,
                        r.to_id.rsplit(':').next().unwrap()
                    ));
                }
            });
            assert_eq!(
                actual,
                [
                    "Host.Copy CALLS Services.Other.Write",
                    "Host.Direct CALLS Services.Other.Write",
                    "Host.Multiline CALLS Services.Other.Write",
                    "Host.Grouped CALLS Services.Other.Write",
                    "Host.Branch CALLS Services.Other.Write",
                    "Host.Branch CALLS Logger.Write",
                    "Host.Scoped CALLS Services.Other.Write",
                    "Host.Scoped CALLS Logger.Write",
                    "Host.Parameter CONSTRUCTS Logger",
                    "Host.Parameter CALLS Services.Other.Write",
                    "Host.Parameter CALLS Logger.Write",
                    "Host.Nested CALLS Services.Other.Write",
                    "Host.Nested CALLS Logger.Write",
                    "Host.Sibling CALLS Logger.Write",
                ],
                "full={full} reverse={reverse}"
            );
        }
    }
}

#[test]
fn markup_scopes_namespaces_and_handlers() {
    let (inv,edges)=scan(&[
        ("ui.xaml","XAML",r#"<Window xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml" x:Class="App.View" xmlns:u="clr-namespace:App">
    <!-- <u:Wrong Click="WrongHandler"/> -->
    <u:Widget Text="WrongHandler" Click="Run" Loaded="{Binding WrongHandler}"/>
    <u:Wrong xmlns:u="clr-namespace:Other" Click="Missing"/>
</Window>"#),
        ("ui.vb",VB,"Namespace App\r\nClass View\r\nSub Run()\r\nEnd Sub\r\nSub WrongHandler()\r\nEnd Sub\r\nEnd Class\r\nClass Widget\r\nEnd Class\r\nClass Wrong\r\nEnd Class\r\nEnd Namespace"),
        ("other.cs","C#","namespace Other; public class View { public void Missing() {} }"),
    ]);
    assert!(inv.failures.is_empty());
    let targets: Vec<_> = edges
        .iter()
        .map(|r| r.to_id.rsplit(':').next().unwrap())
        .collect();
    assert_eq!(targets, ["App.View", "App.Widget", "App.View.Run"]);
}

#[test]
fn literal_project_references_stay_inside_inventory() {
    let (inv, edges) = scan(&[
        (
            "src/A.csproj",
            MSBUILD,
            r#"<Project>
            <ProjectReference Include="..\libs\B&amp;C.vbproj"/>
            <ProjectReference Include="../../src/Other.fsproj"/>
            <ProjectReference Include="$(Root)/Other.fsproj"/>
            <PackageReference Include="Other.fsproj"/>
            <!-- <ProjectReference Include="Other.fsproj"/> -->
        </Project>"#,
        ),
        ("libs/B&C.vbproj", MSBUILD, "<Project />"),
        ("src/Other.fsproj", MSBUILD, "<Project />"),
    ]);
    assert!(inv.failures.is_empty());
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].kind, "IMPORTS");
    assert_eq!(edges[0].to_id, inv.files[1].symbols[1].id);
}

#[test]
fn malformed_files_report_partial_failures() {
    let (inv, edges) = scan(&[
        ("bad.vb", VB, "Module Runner\nSub Start()\nEnd Module"),
        ("bad.xaml", "XAML", "<Panel><Button /></Wrong>"),
        ("bad.csproj", MSBUILD, "<Project><ItemGroup>"),
        ("bad.slnx", MSBUILD, "<Unexpected />"),
        ("bad.sln", MSBUILD, "Project("),
        (
            "external.xaml",
            "XAML",
            r#"<!DOCTYPE x SYSTEM "file:///unused"><x/>"#,
        ),
    ]);
    assert!(edges.is_empty());
    assert_eq!(inv.failures.len(), inv.files.len());
    assert!(inv
        .failures
        .iter()
        .all(|f| f.code == "E_PARSE_ERROR" && !f.file_path.is_empty()));
}

// quick-xml reports an entity reference as its own event, apart from the text
// around it. One outside the root is still text outside the root.
#[test]
fn markup_rejects_stray_entities_and_duplicate_attributes() {
    let (inv, _) = scan(&[
        ("trailing.xaml", "XAML", "<Panel/>&amp;"),
        ("leading.xaml", "XAML", "&#65;<Panel/>"),
        ("duplicate.xaml", "XAML", r#"<Panel Tag="a" Tag="b"/>"#),
        ("ok.xaml", "XAML", r#"<Panel Tag="a &amp; b"/>"#),
    ]);
    let mut failed: Vec<_> = inv.failures.iter().map(|f| f.file_path.as_str()).collect();
    failed.sort();
    assert_eq!(
        failed,
        ["duplicate.xaml", "leading.xaml", "trailing.xaml"]
    );
}

#[test]
fn xaml_selects_the_handler_in_the_nested_csharp_namespace() {
    let (inv, edges) = scan(&[
        (
            "App.cs",
            "C#",
            r#"namespace App {
            namespace Ui {
                /* } namespace Other { */
                public class View {
                    public string Message = "}";
                    public void Run() {}
                }
            }
            public class View { public void Run() {} }
        }"#,
        ),
        (
            "View.xaml",
            "XAML",
            r#"<Window xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
            x:Class="App.Ui.View" Loaded="Run"/>"#,
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(edges.len(), 2);
    for (edge, kind) in edges.iter().zip(["class", "method"]) {
        let target = inv.files[0]
            .symbols
            .iter()
            .find(|s| s.id == edge.to_id)
            .unwrap();
        assert_eq!(target.kind, kind);
        assert!(target.start_line < 9);
    }
}

#[test]
fn vb_multiline_strings_mask_declarations_and_calls() {
    let source = r#"Module Host
    Sub Run()
        ' Ignore a " in a comment.
        Rem " : Ghost()
        Dim body = Function() "café ""quoted"" :
End Sub
Ghost()
Sub Imaginary()
'still ""within"" this literal" : Afterward() : REM "
    End Sub
    Sub Afterward()
    End Sub
    Sub Ghost()
    End Sub
End Module"#;
    for newline in ["\n", "\r\n"] {
        let text = source.replace('\n', newline);
        let (inv, edges) = scan(&[("Host.vb", VB, &text)]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let methods: Vec<_> = inv.files[0]
            .symbols
            .iter()
            .filter(|s| s.kind == "method")
            .collect();
        assert_eq!(
            methods
                .iter()
                .map(|s| (s.name.as_str(), s.start_line, s.end_line))
                .collect::<Vec<_>>(),
            [("Run", 2, 10), ("Afterward", 11, 12), ("Ghost", 13, 14)]
        );
        let calls: Vec<_> = edges.iter().filter(|r| r.kind == "CALLS").collect();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].from_id, methods[0].id);
        assert_eq!(calls[0].to_id, methods[1].id);
        assert_eq!(calls[0].evidence[0].start_line, 9);
    }
}

#[test]
fn vb_lambda_ends_are_not_named_declaration_ends() {
    let source = r#"Module Host
    <DllImport("lib", SetLastError:=True)> Public Function Native() As Integer
    End Function
    Sub Run(value As Integer)
        Dim inline = Function() "not a multiline lambda"
        Dim action = Sub()
            Logger.Write value
        End Sub
        AddHandler b.Click, Sub(s, e)
            Task.Run(Function() As Integer
                Return Native()
            End Function)
        End Sub
        Dim f = Function(x)
            Return x
        End Function
        After(arg:=value) : Logger.Flush value:=value
        Logger.Bad = value
        Logger.Bad += value
    End Sub
    Sub After(arg As Integer)
    End Sub
End Module"#;
    let (inv, edges) = scan(&[
        ("Host.vb", VB, source),
        (
            "Logger.cs",
            "C#",
            r#"class Logger {
            public static void Write(int value) {}
            public static void Flush(int value) {}
            public static void Bad(int value) {}
        }"#,
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let methods: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .filter(|s| s.kind == "method")
        .collect();
    assert_eq!(
        methods
            .iter()
            .map(|s| (s.name.as_str(), s.start_line, s.end_line))
            .collect::<Vec<_>>(),
        [("Native", 2, 3), ("Run", 4, 20), ("After", 21, 22)]
    );
    assert!(methods[0].signature.contains("SetLastError:=True"));
    assert_eq!(
        methods[1].body_hash.as_ref(),
        hash(&normalize(
            &source
                .lines()
                .skip(3)
                .take(17)
                .collect::<Vec<_>>()
                .join("\n")
        ))
    );
    let calls: Vec<_> = edges
        .iter()
        .filter(|r| r.kind == "CALLS")
        .map(|r| {
            assert_eq!(r.from_id, methods[1].id);
            (
                r.to_id.rsplit(':').next().unwrap(),
                r.evidence[0].start_line,
            )
        })
        .collect();
    assert_eq!(
        calls,
        [
            ("Logger.Write", 7),
            ("Host.Native", 11),
            ("Host.After", 17),
            ("Logger.Flush", 17)
        ]
    );
}

#[test]
fn xaml_partial_types_and_custom_events() {
    let (inv, edges) = scan(&[
        ("ui/App.csproj", MSBUILD, "<Project />"),
        (
            "ui/View.cs",
            "C#",
            r#"namespace Ui;
            public partial class View {
                void HandleKey() {}
                void Ignore() {}
                void Duplicate() {}
            }
            public partial class Tile {}"#,
        ),
        (
            "ui/extra/Parts.cs",
            "C#",
            r#"namespace Ui;
            public partial class View {
                void OnToggle() {}
                void OnTap() {}
                void Duplicate(int x) {}
            }
            public partial class Tile {}"#,
        ),
        (
            "ui/View.xaml",
            "XAML",
            r#"<Panel xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
           xmlns:ui="clr-namespace:Ui" x:Class="Ui.View" PreviewKeyDown="HandleKey">
           <ui:Tile ItemTapped="OnTap" Toggled="OnToggle" Text="Ignore"
                x:Name="Ignore" Name="Ignore" Click="Duplicate"/>
        </Panel>"#,
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let targets: Vec<_> = edges
        .iter()
        .map(|r| (r.kind.as_str(), r.to_id.rsplit(':').next().unwrap()))
        .collect();
    assert_eq!(
        targets,
        [
            ("USES_TYPE", "View"),
            ("USES_TYPE", "Tile"),
            ("CALLS", "View.HandleKey"),
            ("CALLS", "View.OnTap"),
            ("CALLS", "View.OnToggle")
        ]
    );
}

#[test]
fn xaml_keeps_distinct_projects_and_non_partial_classes_ambiguous() {
    let partial = "namespace App; public partial class View { }";
    let plain = "namespace App; public class View { }";
    for (a, b, projects) in [
        (partial, partial, true),
        (partial, plain, false),
        (plain, plain, false),
    ] {
        let mut files = vec![
            ("a/View.cs", "C#", a),
            ("b/View.cs", "C#", b),
            ("View.xaml", "XAML", r#"<Panel x:Class="App.View"/>"#),
        ];
        if projects {
            files.extend([
                ("a/A.csproj", MSBUILD, "<Project />"),
                ("b/B.csproj", MSBUILD, "<Project />"),
            ]);
        }
        let (inv, edges) = scan(&files);
        assert!(inv.failures.is_empty());
        assert!(edges.is_empty(), "{edges:?}");
    }
}

#[test]
fn vb_accessor_attributes_preserve_property_and_later_members() {
    let (inv, edges) = scan(&[(
        "View.vb",
        VB,
        r#"Class View
    Public ReadOnly Property Answer As Integer
        <DebuggerStepThrough>
        <DebuggerHidden>
        Get
            Return Compute()
        End Get
    End Property
    Public Property Name As String
        <DebuggerStepThrough> Get
            Return ""
        End Get
        Private Set(value As String)
        End Set
    End Property
    Public Property Auto As String
    <DebuggerHidden>
    Function Compute() As Integer
        Return 42
    End Function
End Class"#,
    )]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let members: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .filter(|s| matches!(s.kind.as_str(), "method" | "property"))
        .map(|s| (s.name.as_str(), s.start_line, s.end_line, s.bodyless))
        .collect();
    assert_eq!(
        members,
        [
            ("Answer", 2, 8, false),
            ("Name", 9, 15, false),
            ("Auto", 16, 16, true),
            ("Compute", 18, 20, false)
        ]
    );
    assert!(edges.iter().any(|e| e.kind == "CALLS"
        && e.from_id.ends_with("View.Answer")
        && e.to_id.ends_with("View.Compute")));
}

#[test]
fn vb_single_partial_modifier_merges_project_types_in_both_orders() {
    let ordinary = (
        "ui/View.vb",
        VB,
        "Public Class View
    Sub Loaded()
    End Sub
End Class
Public Interface IView
End Interface",
    );
    let designer = (
        "ui/View.Designer.vb",
        VB,
        "Partial Class View\nEnd Class\nPartial Interface IView\nEnd Interface",
    );
    let project =
        "<Project><PropertyGroup><RootNamespace>App</RootNamespace></PropertyGroup></Project>";
    let page = "Class Page
    Inherits View
    Implements IView
    Sub Run()
        Dim v As New View()
        v.Loaded()
    End Sub
End Class";
    let client = "Imports App
Module UseView
    Sub Open()
        Dim v As New View()
    End Sub
End Module";
    for parts in [[ordinary, designer], [designer, ordinary]] {
        let (inv, edges) = scan(&[
            parts[0],
            parts[1],
            ("ui/App.vbproj", MSBUILD, project),
            ("ui/Pages/Page.vb", VB, page),
            (
                "ui/View.xaml",
                "XAML",
                r#"<Window x:Class="App.View" Loaded="Loaded"/>"#,
            ),
            ("client/Use.vb", VB, client),
        ]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        for (from, kind, to) in [
            ("class:Page", "EXTENDS", "class:View"),
            ("class:Page", "IMPLEMENTS", "interface:IView"),
            ("method:Page.Run", "CONSTRUCTS", "class:View"),
            ("method:Page.Run", "CALLS", "method:View.Loaded"),
            ("document:View", "USES_TYPE", "class:View"),
            ("document:View", "CALLS", "method:View.Loaded"),
            ("file:client/Use.vb", "IMPORTS", "file:ui/View.vb"),
            ("method:UseView.Open", "CONSTRUCTS", "class:View"),
        ] {
            assert!(
                edges
                    .iter()
                    .any(|e| e.from_id.ends_with(from) && e.kind == kind && e.to_id.ends_with(to)),
                "missing {from} {kind} {to}: {edges:?}"
            );
        }
    }
}

#[test]
fn vb_root_namespaces_follow_project_boundaries_and_global_escape() {
    let app =
        "<Project><PropertyGroup><RootNamespace>Demo.App</RootNamespace></PropertyGroup></Project>";
    let lib =
        "<Project><PropertyGroup><RootNamespace>Library</RootNamespace></PropertyGroup></Project>";
    let source = "Namespace Views
    Class Panel
    End Class
End Namespace
Namespace Global.Shared
    Class Icon
    End Class
End Namespace";
    let window = r#"<Window xmlns:ui="clr-namespace:Demo.App.Views"
        xmlns:g="clr-namespace:Shared" xmlns:l="clr-namespace:Library"
        xmlns:a="clr-namespace:Demo.App">
        <ui:Panel/><g:Icon/><l:Child/><a:Child/>
    </Window>"#;
    let (inv, edges) = scan(&[
        ("app/App.vbproj", MSBUILD, app),
        ("app/Other.csproj", MSBUILD, "<Project />"),
        ("app/Views.vb", VB, source),
        ("app/lib/Lib.vbproj", MSBUILD, lib),
        ("app/lib/Child.vb", VB, "Class Child\nEnd Class"),
        ("Window.xaml", "XAML", window),
    ]);
    assert!(inv.failures.is_empty());
    let names: Vec<_> = edges
        .iter()
        .map(|e| e.evidence[0].detail.as_str())
        .collect();
    assert_eq!(
        names,
        ["Demo.App.Views.Panel", "Shared.Icon", "Library.Child"]
    );
}

#[test]
fn vb_sdk_default_namespace_follows_project_name_unless_overridden() {
    for (property, expected) in [
        ("", true),
        ("<RootNamespace/>", false),
        ("<RootNamespace>Custom</RootNamespace>", false),
        ("<RootNamespace>$(Name)</RootNamespace>", false),
    ] {
        let project = format!(
            "<Project Sdk='Microsoft.NET.Sdk'><PropertyGroup>{property}</PropertyGroup></Project>"
        );
        let (inv, edges) = scan(&[
            ("ui/App.vbproj", MSBUILD, &project),
            ("ui/View.vb", VB, "Class View\nEnd Class"),
            ("ui/View.xaml", "XAML", r#"<Window x:Class="App.View"/>"#),
        ]);
        assert!(inv.failures.is_empty());
        assert_eq!(!edges.is_empty(), expected, "{property}: {edges:?}");
    }
}

#[test]
fn vb_does_not_guess_ambiguous_or_dynamic_root_namespaces() {
    for (property, second) in [
        ("<RootNamespace>App</RootNamespace>", true),
        ("<RootNamespace>$(Name)</RootNamespace>", false),
        ("<RootNamespace Condition='test'>App</RootNamespace>", false),
        (
            "<RootNamespace>App</RootNamespace><RootNamespace>Other</RootNamespace>",
            false,
        ),
    ] {
        let project = format!("<Project><PropertyGroup>{property}</PropertyGroup></Project>");
        let mut files = vec![
            ("A.vbproj", MSBUILD, project.as_str()),
            ("View.vb", VB, "Class View\nEnd Class"),
            ("View.xaml", "XAML", r#"<Window x:Class="App.View"/>"#),
        ];
        if second {
            files.push(("B.vbproj", MSBUILD, "<Project />"));
        }
        let (inv, edges) = scan(&files);
        assert!(inv.failures.is_empty());
        assert!(edges.is_empty(), "{edges:?}");
    }
}

#[test]
fn vb_partial_types_do_not_merge_across_projects_or_without_partial() {
    let ordinary = "Public Class View\nEnd Class";
    let partial = "Partial Class View\nEnd Class";
    for (path, source) in [("other/View.vb", partial), ("ui/Other.vb", ordinary)] {
        let (inv, edges) = scan(&[
            ("ui/App.vbproj", MSBUILD, "<Project/>"),
            ("other/Other.vbproj", MSBUILD, "<Project/>"),
            ("ui/View.vb", VB, ordinary),
            (path, VB, source),
            ("ui/View.xaml", "XAML", r#"<Window x:Class="View"/>"#),
        ]);
        assert!(inv.failures.is_empty());
        assert!(edges.is_empty(), "{edges:?}");
    }
}

#[test]
fn partial_handlers_prefer_implementations_without_merging_overloads() {
    for (lang, declaration, implementation, unrelated) in [
        (
            "C#",
            "partial class View { partial void Save(); }",
            "partial class View { partial void Save() {} }",
            "partial class View { partial void Save(int n) {} }",
        ),
        (
            VB,
            "Partial Class View\nPartial Private Sub Save()\nEnd Sub\nEnd Class",
            "Class View\nPrivate Sub Save()\nEnd Sub\nEnd Class",
            "Class View\nPrivate Sub Save(n As Integer)\nEnd Sub\nEnd Class",
        ),
    ] {
        for reverse in [false, true] {
            for (body, resolved) in [(implementation, true), (unrelated, false)] {
                let mut parts = [("a", lang, declaration), ("b", lang, body)];
                if reverse {
                    parts.reverse();
                }
                let (inv, edges) = scan(&[
                    parts[0],
                    parts[1],
                    (
                        "ui.xaml",
                        "XAML",
                        r#"<Window x:Class="View" Click="Save"/>"#,
                    ),
                ]);
                assert!(inv.failures.is_empty(), "{:?}", inv.failures);
                let calls: Vec<_> = edges.iter().filter(|e| e.kind == "CALLS").collect();
                assert_eq!(
                    calls.len(),
                    usize::from(resolved),
                    "{lang}: {:?} {:?} {calls:?}",
                    inv.files[0].symbols,
                    inv.files[1].symbols
                );
                if resolved {
                    assert!(calls[0].to_id.contains(":b:"), "{calls:?}");
                }
            }
        }
    }
}

#[test]
fn vb_ambiguous_import_stays_ambiguous_in_both_orders() {
    for imports in ["A, B", "B, A"] {
        let src =
            format!("Imports {imports}\nModule Use\n Sub Main()\n Save()\n End Sub\nEnd Module");
        let (inv,edges) = scan(&[
            ("A.vb",VB,"Namespace A\nModule Jobs\nSub Save()\nEnd Sub\nSub Save(i As Integer)\nEnd Sub\nEnd Module\nEnd Namespace"),
            ("B.vb",VB,"Namespace B\nModule Tasks\nSub Save()\nEnd Sub\nEnd Module\nEnd Namespace"),
            ("Main.vb", VB, &src),
        ]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert!(!edges.iter().any(|e| e.kind == "CALLS"), "{edges:?}");
    }
}

#[test]
fn csharp_raw_literals_do_not_move_following_types() {
    let (inv, edges) = scan(&[
        (
            "App.cs",
            "C#",
            r####"namespace App {
            class Data {
                string label = """
                  " } } namespace Fake { {
                  """;
            }
            class View { void Save() {} }
        }"####,
        ),
        (
            "ui.xaml",
            "XAML",
            r#"<Window x:Class="App.View" Click="Save"/>"#,
        ),
    ]);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert!(
        edges
            .iter()
            .any(|e| e.kind == "CALLS" && e.to_id.ends_with(":View.Save")),
        "{edges:?}"
    );
}

#[test]
fn csharp_interpolation_keeps_nested_literals_out_of_namespaces() {
    for literal in [
        r#"$"{("}")}""#,
        r#"$@"{{escaped}} {("}")}""#,
        r#"$"{($"inner {("}")}")}""#,
    ] {
        let code = format!("namespace App {{ class Data {{ string text = {literal}; }}\n class View {{ void Save() {{}} }} }}");
        let (inv, edges) = scan(&[
            ("App.cs", "C#", &code),
            (
                "View.xaml",
                "XAML",
                r#"<Window x:Class="App.View" Click="Save"/>"#,
            ),
        ]);
        assert!(inv.failures.is_empty(), "{literal} {:?}", inv.failures);
        assert!(
            edges
                .iter()
                .any(|e| e.kind == "CALLS" && e.to_id.ends_with(":View.Save")),
            "{literal} {edges:?}"
        );
    }
}

#[test]
fn vb_implicit_continuation_preserves_overload_identity() {
    let overloads = |types: &[&str]| {
        let mut code = String::from("Class View\n");
        for ty in types {
            code.push_str(&format!("  Sub Save(\n    value As {ty}, ' ) ignored\n    Optional text As String = \"(\"\n  )\n  End Sub\n"));
        }
        code.push_str("End Class");
        let (inv, _) = scan(&[("View.vb", VB, &code)]);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut ids = HashMap::new();
        for s in inv.files[0].symbols.iter().filter(|s| s.kind == "method") {
            assert!(s.signature.contains("Optional text"), "{}", s.signature);
            assert!(ids.insert(s.signature.clone(), s.id.clone()).is_none());
        }
        assert_eq!(ids.len(), types.len());
        ids
    };
    let original = overloads(&["Integer", "String"]);
    let reordered = overloads(&["String", "Long", "Integer"]);
    for (signature, id) in original {
        assert_eq!(reordered.get(&signature), Some(&id));
    }
}

#[test]
fn vb_signature_names_follow_project_imports_and_lexical_scope() {
    let src = r#"Imports A, B, Pick = B.Item, Other = Global.External
Namespace A
    Class Item
    End Class
End Namespace
Namespace B
    Class Item
    End Class
    Class Worker
        Function Convert(<Attr> ByRef x As A.Item, y As List(Of itEM())) As ITEM
        End Function
        Function Explicit(y As Global.APP.A.Item) As Other . Token
        End Function
        Function Item(value As Item) As Item
        End Function
        Property Current As Pick
        Property Initial As New Missing(0, Pick)
        Function Hide(Of Item)(y As Item) As Item
        End Function
    End Class
    Class Container(Of Item)
        Sub Hidden(y As Item)
        End Sub
    End Class
End Namespace
Class Unrelated
    Function Unknown(x As Item) As Missing.Item
    End Function
    Sub Ignore(Optional Pick As String = "As Pick")
    End Sub
    Sub ByAlias(values(,) As pIck)
    End Sub
End Class"#;
    let mut files = [
        ("app/Types.vb", VB, src),
        (
            "app/Test.vbproj",
            MSBUILD,
            "<Project><PropertyGroup><RootNamespace>App</RootNamespace></PropertyGroup></Project>",
        ),
        (
            "lib/Token.cs",
            "C#",
            "namespace External { public class Token {} }",
        ),
    ];
    for _ in 0..2 {
        let (inv, edges) = scan(&files);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let types: Vec<_> = edges
            .iter()
            .filter(|r| r.kind.ends_with("_TYPE"))
            .map(|r| {
                (
                    r.from_id.rsplit(':').next().unwrap(),
                    r.kind.as_str(),
                    r.to_id.rsplit(':').next().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            types,
            [
                ("B.Worker.Convert", "USES_TYPE", "A.Item"),
                ("B.Worker.Convert", "PARAM_TYPE", "A.Item"),
                ("B.Worker.Convert", "USES_TYPE", "B.Item"),
                ("B.Worker.Convert", "PARAM_TYPE", "B.Item"),
                ("B.Worker.Convert", "RETURNS_TYPE", "B.Item"),
                ("B.Worker.Explicit", "USES_TYPE", "A.Item"),
                ("B.Worker.Explicit", "PARAM_TYPE", "A.Item"),
                ("B.Worker.Explicit", "USES_TYPE", "Token"),
                ("B.Worker.Explicit", "RETURNS_TYPE", "Token"),
                ("B.Worker.Item", "USES_TYPE", "B.Item"),
                ("B.Worker.Item", "PARAM_TYPE", "B.Item"),
                ("B.Worker.Item", "RETURNS_TYPE", "B.Item"),
                ("B.Worker.Current", "USES_TYPE", "B.Item"),
                ("B.Worker.Current", "RETURNS_TYPE", "B.Item"),
                ("Unrelated.ByAlias", "USES_TYPE", "B.Item"),
                ("Unrelated.ByAlias", "PARAM_TYPE", "B.Item"),
            ]
        );
        files.reverse();
    }
}

#[test]
fn vb_array_receivers_do_not_dispatch_to_the_element_type() {
    let (inv, edges) = scan(&[(
        "Array.vb",
        VB,
        r#"Class Worker
    Sub Clone()
    End Sub
End Class
Class Host
    Sub Clone()
    End Sub
    Function GetValues() As Worker()
    End Function
    Sub Run(values As Worker(), matrix As Worker(,), byName() As Worker)
        values.Clone()
        matrix.Clone()
        byName.Clone()
        Dim copy = values, another As Worker()()
        copy.Clone()
        another.Clone()
        Dim local(5) As Worker, inferred = New Worker(3) {}
        local.Clone()
        inferred.Clone()
        Dim assigned As Object
        assigned = New Worker() {}
        assigned.Clone()
        GetValues().Clone()
    End Sub
    Sub Single(value As Worker)
        value.Clone()
    End Sub
    Sub Nested()
        Dim initialized = New Worker() {New Worker()}
        initialized.Clone()
    End Sub
    Sub Created()
        Dim fresh = New Worker()
        fresh.Clone()
    End Sub
End Class"#,
    )]);
    assert!(inv.failures.is_empty());
    let constructors: Vec<_> = edges
        .iter()
        .filter(|r| r.kind == "CONSTRUCTS")
        .map(|r| r.from_id.rsplit(':').next().unwrap())
        .collect();
    assert_eq!(constructors, ["Host.Nested", "Host.Created"]);
    let calls: Vec<_> = edges
        .iter()
        .filter(|r| r.kind == "CALLS")
        .map(|r| {
            (
                r.from_id.rsplit(':').next().unwrap(),
                r.to_id.rsplit(':').next().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        calls,
        [
            ("Host.Run", "Host.GetValues"),
            ("Host.Single", "Worker.Clone"),
            ("Host.Created", "Worker.Clone")
        ]
    );
    assert!(edges.iter().any(|r| r.kind == "RETURNS_TYPE"
        && r.from_id.ends_with("Host.GetValues")
        && r.to_id.ends_with(":Worker")));
}
