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
