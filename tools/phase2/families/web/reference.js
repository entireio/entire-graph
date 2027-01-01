const fs = require("fs");
const ts = require("/opt/reference/node_modules/typescript");
const language = process.argv[1];
const filename = process.argv[2];
const text = fs.readFileSync("/input/" + filename, "utf8");

async function targets() {
    let source = text;
    if (language === "EJS")
        return require("ejs").render(text).trim().split("\n").map(line => line.trim().split(" "));
    if (language === "Vue") {
        const vue = require("@vue/compiler-sfc");
        const {descriptor, errors} = vue.parse(text, {filename});
        if (errors.length) throw errors[0];
        source = vue.compileScript(descriptor, {id:"static"}).content;
    }
    if (language === "Svelte")
        source = require("svelte/compiler").compile(text,{generate:"server"}).js.code;
    if (language === "Astro")
        source = (await require("@astrojs/compiler").convertToTSX(text)).code;
    const file = "/tmp/Probe." + (language === "JavaScript" ? "js" : "tsx");
    fs.writeFileSync(file, source);
    const program = ts.createProgram([file], {jsx:ts.JsxEmit.Preserve,noLib:true,noResolve:true,
        types:[],allowJs:true,checkJs:true});
    const ast = program.getSourceFile(file);
    const checker = program.getTypeChecker();
    const edges = [];
    function visit(node) {
        if (ts.isFunctionDeclaration(node) && ["pickup", "deliver"].includes(node.name?.text)) {
            for (const s of node.body.statements) {
                if (!ts.isReturnStatement(s) || !ts.isCallExpression(s.expression)) continue;
                const def = checker.getResolvedSignature(s.expression)?.getDeclaration();
                if (!def || def.getSourceFile() !== ast || !ts.isClassDeclaration(def.parent))
                    throw Error("not an in-file class member");
                edges.push([node.name.text, def.parent.name.text + "." + def.name.text]);
            }
        }
        ts.forEachChild(node, visit);
    }
    visit(ast);
    return edges;
}
targets().then(rows => console.log(JSON.stringify(rows)));
