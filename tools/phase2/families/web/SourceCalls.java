// Run only this inspector. Javac parses and attributes the input sources
// with annotation processing disabled. No target bytecode is generated.
import com.sun.source.tree.*;
import com.sun.source.util.*;
import java.nio.file.*;
import java.util.*;
import javax.lang.model.element.*;
import javax.tools.*;

public final class SourceCalls extends TreePathScanner<Void, String> {
    private final Trees trees;
    private final Path root;
    private final Map<Element, String> declarations = new HashMap<>();
    private final List<Site> sites = new ArrayList<>();

    private record Site(String caller, Element target, long line) {}

    private SourceCalls(Trees trees, Path root) {
        this.trees = trees;
        this.root = root;
    }

    @Override public Void visitClass(ClassTree tree, String outer) {
        return super.visitClass(tree, null);
    }

    @Override public Void visitMethod(MethodTree tree, String outer) {
        var method = trees.getElement(getCurrentPath());
        if (method == null || method.getKind() != ElementKind.METHOD) return null;
        var unit = getCurrentPath().getCompilationUnit();
        var positions = trees.getSourcePositions();
        long start = positions.getStartPosition(unit, tree);
        long end = tree.getBody() == null ? positions.getEndPosition(unit, tree)
            : positions.getStartPosition(unit, tree.getBody());
        if (start < 0 || end < start) return null;
        String path = root.relativize(Path.of(unit.getSourceFile().toUri())).toString();
        String id = path + ":" + start + ":" + tree.getName();
        if (declarations.put(method, id) != null) throw new AssertionError(id);
        System.out.printf("decl\t%s\t%d\t%d\t%s\t%s%n", id,
            unit.getLineMap().getLineNumber(start), unit.getLineMap().getLineNumber(end),
            method.getEnclosingElement(), method);
        return scan(tree.getBody(), id);
    }

    @Override public Void visitMethodInvocation(MethodInvocationTree tree, String caller) {
        if (caller != null) {
            var target = trees.getElement(getCurrentPath());
            var unit = getCurrentPath().getCompilationUnit();
            long start = trees.getSourcePositions().getStartPosition(unit, tree);
            if (start >= 0 && target != null && target.getKind() == ElementKind.METHOD) {
                sites.add(new Site(caller, target, unit.getLineMap().getLineNumber(start)));
            }
        }
        return super.visitMethodInvocation(tree, caller);
    }

    public static void main(String[] args) throws Exception {
        Path root = Path.of(args[0]);
        var compiler = ToolProvider.getSystemJavaCompiler();
        var diagnostics = new DiagnosticCollector<JavaFileObject>();
        try (var files = compiler.getStandardFileManager(diagnostics, Locale.ROOT, null);
             var paths = Files.walk(root)) {
            var sources = paths.filter(p -> p.toString().endsWith(".java")).sorted().toList();
            var task = (JavacTask) compiler.getTask(null, files, diagnostics,
                List.of("-proc:none", "--release", "17", "-classpath", "/empty"), null,
                files.getJavaFileObjectsFromPaths(sources));
            var units = task.parse();
            task.analyze();
            var errors = diagnostics.getDiagnostics().stream()
                .filter(d -> d.getKind() == Diagnostic.Kind.ERROR).toList();
            if (!errors.isEmpty()) throw new AssertionError(errors);
            var ref = new SourceCalls(Trees.instance(task), root);
            for (var unit : units) ref.scan(unit, null);
            for (var site : ref.sites) {
                String target = ref.declarations.get(site.target);
                if (target != null)
                    System.out.printf("site\t%s\t%s\t%d%n", site.caller, target, site.line);
            }
            System.out.println("compiler\t" + Runtime.version());
        }
    }
}
