// Attribute a local source slice without loading any project scripts or plugins.
const ts = require("/opt/reference/node_modules/typescript");
const path = require("path");
const root = process.argv[2];
const files = ts.sys.readDirectory(root, [".ts"]).sort();
const config = ts.readConfigFile(path.join(root, "tsconfig.json"), ts.sys.readFile);
if (config.error) throw new Error(config.error.messageText);
const options = ts.convertCompilerOptionsFromJson(config.config.compilerOptions, root).options;
const program = ts.createProgram(files, {
    ...options, types: [], plugins: [], noEmit: true, composite: false, isolatedDeclarations: false,
});
const checker = program.getTypeChecker();
const known = new Map();
const calls = [];
const line = (file, at) => 1 + file.getLineAndCharacterOfPosition(at).line;

function signature(node) {
    if (ts.isFunctionDeclaration(node) || ts.isMethodDeclaration(node))
        return node.body && node.name && ts.isIdentifier(node.name) ? node.name : null;
    if ((ts.isArrowFunction(node) || ts.isFunctionExpression(node)) &&
        ts.isVariableDeclaration(node.parent) && ts.isIdentifier(node.parent.name))
        return node.parent.name;
    return null;
}

function walk(node, file, caller) {
    if (ts.isClassLike(node)) caller = null;
    if (ts.isFunctionLike(node)) {
        const name = signature(node);
        // Do not give nested callback calls to the enclosing declaration.
        if (name) {
            const start = name.parent.getStart(file);
            caller = path.relative(root, file.fileName) + ":" + start + ":" + name.text;
            const row = [caller, line(file, start), line(file, name.getStart(file))];
            known.set(node, caller);
            console.log(["decl", ...row].join("\t"));
        } else {
            caller = null;
        }
    }
    if (caller && ts.isCallExpression(node)) calls.push({file, node, caller});
    ts.forEachChild(node, child => walk(child, file, caller));
}

const errors = new Map();
for (const file of program.getSourceFiles()) {
    if (file.isDeclarationFile || !file.fileName.startsWith(root + "/")) continue;
    if (program.getSyntacticDiagnostics(file).length) throw Error("malformed " + file.fileName);
    const diagnostics = program.getSemanticDiagnostics(file)
        .filter(d => d.category === ts.DiagnosticCategory.Error);
    errors.set(file, diagnostics);
    for (const d of diagnostics) {
        console.log(["error", path.relative(root, file.fileName), line(file,d.start), d.code,
            ts.flattenDiagnosticMessageText(d.messageText, " ").replace(/[\r\n\t]/g, " ")].join("\t"));
    }
    walk(file, file, null);
}

for (const {file, node, caller} of calls) {
    const decl = checker.getResolvedSignature(node)?.getDeclaration();
    let target = known.get(decl);
    if (!target && decl?.name) {
        const implementations = checker.getSymbolAtLocation(decl.name)?.declarations?.filter(d => known.has(d));
        if (implementations?.length === 1) target = known.get(implementations[0]);
    }
    if (!target) continue;
    const start = node.getStart(file);
    const uncertain = errors.get(file).some(d => d.start < node.end && d.start + d.length > start);
    console.log([uncertain ? "excluded" : "site", caller, target, line(file,start)].join("\t"));
}
console.log("compiler\t" + ts.version);
