package sem

import (
	"strings"
	"testing"
)

// Swift call idioms the generic scanners miss (evidence: on apple/swift-nio the
// focus method ByteBuffer.discardReadBytes resolved 0/3 inbound CALLS edges):
// labeled/inout parameters (`remainder buffer: inout ByteBuffer`), enum-case
// pattern bindings dispatched inside a defer block (`case .available(var
// buffer):` ... `defer { buffer.discardReadBytes() }`), and force-unwrapped
// optional stored-property receivers (`self._buffer!.discardReadBytes()`).
func TestSwiftReceiverTypedCallIdioms(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Sources/NIOCore/ByteBuffer-core.swift", `public struct ByteBuffer {
    internal var _readerIndex: Int = 0

    @discardableResult
    public mutating func discardReadBytes() -> Bool {
        guard self._readerIndex > 0 else {
            return false
        }
        return true
    }
}
`)
	writeFile(t, repo, "Sources/NIOCore/Codec.swift", `struct B2MDBuffer {
    enum BufferAvailability {
        case bufferAlreadyBeingProcessed
        case nothingAvailable
        case available(ByteBuffer)
    }

    private var buffers: [ByteBuffer] = []

    func startProcessing(allowEmptyBuffer: Bool) -> BufferAvailability {
        return .nothingAvailable
    }

    mutating func finishProcessing(remainder buffer: inout ByteBuffer) {
        if buffer.readableBytes == 0 && self.buffers.isEmpty {
            return
        }
        buffer.discardReadBytes()
    }
}

final class ByteToMessageHandler {
    private var buffer = B2MDBuffer()

    private func withNextBuffer(allowEmptyBuffer: Bool) -> Bool {
        switch self.buffer.startProcessing(allowEmptyBuffer: allowEmptyBuffer) {
        case .available(var buffer):
            var possiblyReclaimBytes = false
            defer {
                if possiblyReclaimBytes {
                    buffer.discardReadBytes()
                }
                self.buffer.finishProcessing(remainder: &buffer)
            }
            possiblyReclaimBytes = true
            return true
        default:
            return false
        }
    }

    func drain(_ buffer: inout ByteBuffer) {
        buffer.discardReadBytes()
    }

    func reclaimPending() {
        var pending: ByteBuffer? = nil
        pending!.discardReadBytes()
    }

    func makeAndDrain() {
        var scratch = ByteBuffer()
        scratch.discardReadBytes()
    }
}

extension ByteToMessageHandler {
    func debugDescription(buffer: ByteBuffer) -> String {
        let text = """
            buffer.discardReadBytes()
            leaked(
            """
        return text
    }

    func summary(buffer: ByteBuffer, count: Int) -> String {
        return "buffer.discardReadBytes() ran \(count) times"
    }
}
`)
	writeFile(t, repo, "Sources/NIOCore/Processor.swift", `public protocol ByteDecoder {
    func didDecode(message: String)
    func shouldReclaim() -> Bool
}

extension ByteDecoder {
    public func shouldReclaim() -> Bool {
        return true
    }
}

final class DefaultDelegate: ByteDecoder {
    func didDecode(message: String) {
    }
}

final class Processor {
    internal private(set) var _buffer: ByteBuffer?
    weak var delegate: ByteDecoder?

    func _postDecodeCheck() {
        if self.delegate!.shouldReclaim() {
            self._buffer!.discardReadBytes()
        }
        delegate?.didDecode(message: "done")
    }
}
`)

	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}

	calls := map[string]RelationRecord{}
	for _, r := range snapshot.Relations {
		if r.Type == "CALLS" {
			calls[lastSegment(r.FromID)+"->"+lastSegment(r.ToID)] = r
		}
	}

	// Labeled inout parameter (`remainder buffer: inout ByteBuffer`): no branch
	// of the generic parameterVarTypes understands the argument label.
	if r, ok := calls["B2MDBuffer.finishProcessing->ByteBuffer.discardReadBytes"]; !ok || r.Reason != "method call resolved via typed parameter receiver" {
		t.Fatalf("labeled inout parameter receiver not resolved: %#v", calls)
	}
	// Underscore-labeled inout parameter (`_ buffer: inout ByteBuffer`).
	if r, ok := calls["ByteToMessageHandler.drain->ByteBuffer.discardReadBytes"]; !ok || r.Reason != "method call resolved via typed parameter receiver" {
		t.Fatalf("underscore-labeled parameter receiver not resolved: %#v", calls)
	}
	// Enum-case pattern binding (`case .available(var buffer):`, payload typed
	// by the same file's `case available(ByteBuffer)` declaration), with the
	// call sitting inside a defer block.
	if r, ok := calls["ByteToMessageHandler.withNextBuffer->ByteBuffer.discardReadBytes"]; !ok || r.Resolution != "type_inferred" {
		t.Fatalf("enum-case binding receiver (defer block) not resolved: %#v", calls)
	}
	// Declared-type optional local with a force-unwrapped call
	// (`var pending: ByteBuffer? = nil` ... `pending!.discardReadBytes()`).
	if r, ok := calls["ByteToMessageHandler.reclaimPending->ByteBuffer.discardReadBytes"]; !ok || r.Resolution != "type_inferred" {
		t.Fatalf("declared-type local with force-unwrap not resolved: %#v", calls)
	}
	// Constructor-initialized local (`var scratch = ByteBuffer()`), the
	// pre-existing generic tier: must keep working alongside the Swift ones.
	if _, ok := calls["ByteToMessageHandler.makeAndDrain->ByteBuffer.discardReadBytes"]; !ok {
		t.Fatalf("constructor-initialized local receiver not resolved: %#v", calls)
	}
	// Force-unwrapped optional stored property
	// (`internal private(set) var _buffer: ByteBuffer?` +
	// `self._buffer!.discardReadBytes()`).
	if r, ok := calls["Processor._postDecodeCheck->ByteBuffer.discardReadBytes"]; !ok || r.Reason != "method call resolved via typed property receiver" {
		t.Fatalf("optional stored-property receiver not resolved: %#v", calls)
	}
	// Protocol-typed property calling a requirement that has an extension
	// default: resolves to the protocol's own method symbol.
	if r, ok := calls["Processor._postDecodeCheck->ByteDecoder.shouldReclaim"]; !ok || r.Reason != "method call resolved via typed property receiver" {
		t.Fatalf("protocol-typed property receiver (default impl) not resolved: %#v", calls)
	}
	// Protocol-typed property calling a bodyless requirement (no method symbol
	// on the protocol): resolves to the unique implementing method, like the Go
	// interface fallback. Also exercises the `?.` optional-chained receiver.
	if r, ok := calls["Processor._postDecodeCheck->DefaultDelegate.didDecode"]; !ok || r.Reason != "protocol-typed receiver call resolved to the unique implementing method" || r.Resolution != "name_only" {
		t.Fatalf("protocol requirement not resolved to unique implementing method: %#v", calls)
	}
	// Multiline string bodies must not register call sites: debugDescription's
	// typed `buffer` parameter plus the leaked `buffer.discardReadBytes()` text
	// would otherwise produce a confident false edge.
	if _, ok := calls["ByteToMessageHandler.debugDescription->ByteBuffer.discardReadBytes"]; ok {
		t.Fatalf("multiline string body leaked a call site: %#v", calls)
	}
	// Single-line strings (including interpolation segments) likewise.
	if _, ok := calls["ByteToMessageHandler.summary->ByteBuffer.discardReadBytes"]; ok {
		t.Fatalf("single-line string body leaked a call site: %#v", calls)
	}
}

func TestSwiftParameterVarTypes(t *testing.T) {
	cases := []struct {
		signature string
		name      string
		want      map[string]string
	}{
		{
			signature: "mutating func finishProcessing(remainder buffer: inout ByteBuffer)",
			name:      "finishProcessing",
			want:      map[string]string{"buffer": "ByteBuffer"},
		},
		{
			signature: "func drain(_ buffer: ByteBuffer)",
			name:      "drain",
			want:      map[string]string{"buffer": "ByteBuffer"},
		},
		{
			signature: "func write(to target: ByteBuffer = ByteBuffer(), flush: Bool)",
			name:      "write",
			want:      map[string]string{"target": "ByteBuffer", "flush": "Bool"},
		},
		{
			// Attributes and ownership modifiers are skipped; function-type
			// parameters yield nothing.
			signature: "@inlinable public func process(_ body: (inout ByteBuffer) throws -> Void, on loop: EventLoop, count: Int) rethrows",
			name:      "process",
			want:      map[string]string{"loop": "EventLoop", "count": "Int"},
		},
		{
			// Qualified and generic types collapse to the terminal segment.
			signature: "func enqueue(state: B2MDBuffer.BufferAvailability, buffers: CircularBuffer<ByteBuffer>)",
			name:      "enqueue",
			want:      map[string]string{"state": "BufferAvailability", "buffers": "CircularBuffer"},
		},
		{
			signature: "init(wrapping buffer: ByteBuffer)",
			name:      "init",
			want:      map[string]string{"buffer": "ByteBuffer"},
		},
		{
			// The parens belonging to an attribute before the func keyword must
			// not be mistaken for the parameter list.
			signature: "@available(*, deprecated) func flush(buffer b: ByteBuffer)",
			name:      "flush",
			want:      map[string]string{"b": "ByteBuffer"},
		},
	}
	for _, tc := range cases {
		got := swiftParameterVarTypes(tc.signature, tc.name)
		if len(got) != len(tc.want) {
			t.Fatalf("swiftParameterVarTypes(%q) = %#v, want %#v", tc.signature, got, tc.want)
		}
		for name, typeName := range tc.want {
			if got[name] != typeName {
				t.Fatalf("swiftParameterVarTypes(%q)[%s] = %q, want %q", tc.signature, name, got[name], typeName)
			}
		}
	}
}

func TestSwiftLocalVarTypes(t *testing.T) {
	payloads := map[string]string{"available": "ByteBuffer"}
	block := `
        var pending: ByteBuffer? = nil
        let loop: EventLoop
        switch self.buffer.startProcessing() {
        case .available(var buffer):
            buffer.discardReadBytes()
        case .nothingAvailable:
            break
        }
        if case let .available(remainder) = state {
            remainder.discardReadBytes()
        }
        // A name bound to two different types is dropped.
        let twice: ByteBuffer? = nil
        let twice: EventLoop? = nil
        // Non-capitalized annotations never bind.
        let flag: eventKind = .none
`
	got := swiftLocalVarTypes(block, payloads)
	want := map[string]string{
		"pending":   "ByteBuffer",
		"loop":      "EventLoop",
		"buffer":    "ByteBuffer",
		"remainder": "ByteBuffer",
	}
	if len(got) != len(want) {
		t.Fatalf("swiftLocalVarTypes = %#v, want %#v", got, want)
	}
	for name, typeName := range want {
		if got[name] != typeName {
			t.Fatalf("swiftLocalVarTypes[%s] = %q, want %q", name, got[name], typeName)
		}
	}
}

func TestSwiftFileTypeInfo(t *testing.T) {
	content := `struct B2MDBuffer {
    enum BufferAvailability {
        case bufferAlreadyBeingProcessed
        case nothingAvailable
        case available(ByteBuffer)
    }

    enum Wrapped {
        case labeled(buffer: ByteBuffer)
        case pair(ByteBuffer, Int)
    }

    internal private(set) var _buffer: ByteBuffer?
    weak var delegate: ByteDecoder?
    private var buffers = CircularBuffer<ByteBuffer>(initialCapacity: 4)
    // No modifier: could be a method-body local, so it never binds.
    var state: State = .ready

    func startProcessing() -> BufferAvailability {
        // A switch pattern spells the case with a leading dot and never
        // registers as a payload declaration.
        let local: Int = 0
        return .nothingAvailable
    }
}

final class Other {
    // Same property name with a different type: dropped, not guessed.
    internal var _buffer: EventLoop?

    // Computed property in a type body: the brace body marks it a
    // property even without modifiers.
    var mediaType: HTTPMediaType {
        return .plainText
    }
}

extension Request {
    // Computed property in an extension block.
    public var fileio: FileIO {
        return .init(request: self)
    }
}

protocol RequestProvider {
    // Protocol property requirement.
    var currentRequest: Request { get }
}
`
	info := swiftFileTypeInfo(content)
	if info.props["delegate"] != "ByteDecoder" || info.props["buffers"] != "CircularBuffer" {
		t.Fatalf("props = %#v", info.props)
	}
	if info.props["mediaType"] != "HTTPMediaType" || info.props["fileio"] != "FileIO" || info.props["currentRequest"] != "Request" {
		t.Fatalf("computed properties not collected: %#v", info.props)
	}
	if _, ok := info.props["_buffer"]; ok {
		t.Fatalf("conflicting property type not dropped: %#v", info.props)
	}
	if _, ok := info.props["state"]; ok {
		t.Fatalf("unmodified declaration bound as property: %#v", info.props)
	}
	if _, ok := info.props["local"]; ok {
		t.Fatalf("method-body local bound as property: %#v", info.props)
	}
	if info.enumPayloads["available"] != "ByteBuffer" || info.enumPayloads["labeled"] != "ByteBuffer" {
		t.Fatalf("enumPayloads = %#v", info.enumPayloads)
	}
	if _, ok := info.enumPayloads["pair"]; ok {
		t.Fatalf("multi-payload case bound: %#v", info.enumPayloads)
	}
	if _, ok := info.enumPayloads["nothingAvailable"]; ok {
		t.Fatalf("payload-less case bound: %#v", info.enumPayloads)
	}
}

func TestSwiftReceiverCallsOperators(t *testing.T) {
	block := `
        self._buffer!.discardReadBytes()
        delegate?.didDecode(message: "done")
        buffer.write(bytes)
        let text = """
            masked.leakedCall()
            """
`
	calls := swiftReceiverCalls(block)
	byKey := map[string]receiverCall{}
	for _, c := range calls {
		byKey[c.Receiver+"."+c.Method] = c
	}
	if _, ok := byKey["_buffer.discardReadBytes"]; !ok {
		t.Fatalf("force-unwrapped receiver missed: %#v", calls)
	}
	if _, ok := byKey["delegate.didDecode"]; !ok {
		t.Fatalf("optional-chained receiver missed: %#v", calls)
	}
	if _, ok := byKey["buffer.write"]; !ok {
		t.Fatalf("plain receiver missed: %#v", calls)
	}
	if _, ok := byKey["masked.leakedCall"]; ok {
		t.Fatalf("multiline string body leaked a call site: %#v", calls)
	}
	if strings.Contains(stripSwiftCodeText(block), "leakedCall") {
		t.Fatalf("stripSwiftCodeText left multiline string body intact")
	}
}

// Swift property-chain receivers (evidence: on vapor/vapor the focus method
// FileIO.streamFile resolved 0/5 inbound CALLS edges): every caller spells
// `request.fileio.streamFile(...)` / `req.fileio.streamFile(...)`, where
// `fileio` is a computed property declared in `extension Request` — in the
// callee's file, not the callers' — and `req` is an unannotated route-handler
// closure parameter. The outbound edges from streamFile hop through locals
// bound from property chains (`if let firstRange = contentRange.ranges.first`)
// into extension methods on dotted nested types (HTTPFields.Range.Value).
func TestSwiftPropertyChainReceiverCalls(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Sources/Vapor/Request/Request.swift", `public final class Request: Sendable {
    public var headers: HTTPFields {
        get { self.requestBox.headers }
        set { self.requestBox.headers = newValue }
    }

    public var url: URI = .init()
}
`)
	writeFile(t, repo, "Sources/Vapor/Utilities/FileIO.swift", `extension Request {
    public var fileio: FileIO {
        return .init(request: self)
    }
}

public struct FileIO: Sendable {
    let request: Request

    public func streamFile(
        at path: String,
        mediaType: HTTPMediaType? = nil,
        advancedETagComparison: Bool = false,
        onCompleted: @escaping @Sendable (Result<Void, any Error>) async throws -> () = { _ in }
    ) async throws -> Response {
        let contentRange: HTTPFields.Range?
        if let rangeFromHeaders = request.headers.range {
            contentRange = rangeFromHeaders
        } else {
            contentRange = nil
        }
        let response = Response(status: .ok)
        if let contentRange = contentRange {
            if let firstRange = contentRange.ranges.first {
                let range = try firstRange.asResponseContentRange(limit: 100)
                let text = firstRange.serialize()
                response.headers.contentRange = HTTPFields.ContentRange(range: range, text: text)
            }
        }
        if
            let fileExtension = path.components(separatedBy: ".").last,
            let type = mediaType ?? HTTPMediaType.fileExtension(fileExtension)
        {
            response.headers.contentType = type
        }
        return response
    }
}
`)
	writeFile(t, repo, "Sources/Vapor/HTTP/HTTPFields+ContentRange.swift", `extension HTTPFields {
    public struct Range: Sendable, Equatable {
        public let unit: RangeUnit
        public let ranges: [HTTPFields.Range.Value]

        public init(unit: RangeUnit, ranges: [HTTPFields.Range.Value]) {
            self.unit = unit
            self.ranges = ranges
        }
    }

    public struct ContentRange: Equatable {
        public let range: HTTPFields.ContentRange.Value
    }

    public var range: Range? {
        get {
            return HTTPFields.Range(directives: self.parseDirectives(name: .range))
        }
        set {
            self[.range] = newValue.serialize()
        }
    }
}

extension HTTPFields.Range {
    public enum Value: Sendable, Equatable {
        case start(value: Int)
        case tail(value: Int)

        public func serialize() -> String {
            return ""
        }
    }
}

extension HTTPFields.ContentRange {
    public enum Value: Equatable {
        case within(start: Int, end: Int)

        public func serialize() -> String {
            return ""
        }
    }
}

extension HTTPFields.Range.Value {
    public func asResponseContentRange(limit: Int) throws -> HTTPFields.ContentRange.Value {
        return .within(start: 0, end: limit)
    }
}
`)
	writeFile(t, repo, "Sources/Vapor/HTTP/HTTPMediaType.swift", `public struct HTTPMediaType: Sendable, Equatable {
    public let type: String
    public let subType: String

    public static func fileExtension(_ ext: String) -> HTTPMediaType? {
        fileExtensionMediaTypeMapping[ext]
    }
}

let fileExtensionMediaTypeMapping: [String: HTTPMediaType] = [:]
`)
	writeFile(t, repo, "Sources/Vapor/Middleware/FileMiddleware.swift", `public final class FileMiddleware {
    private let publicDirectory: String

    public func respond(to request: Request, chainingTo next: any Responder) async throws -> Response {
        let absPath = self.publicDirectory + request.url.path
        return try await request
            .fileio
            .streamFile(at: absPath, advancedETagComparison: true)
            .cachePolicy(cachePolicy)
    }
}
`)
	writeFile(t, repo, "Tests/VaporTests/FileTests.swift", `import Testing

struct FileTests {
    @Test("Test Stream File")
    func testStreamFile() async throws {
        try await withApp { app in
            app.get("file-stream") { req -> Response in
                return try await req.fileio.streamFile(at: #filePath, advancedETagComparison: true) { result in
                    do {
                        try result.get()
                    } catch {
                        Issue.record("File Stream should have succeeded")
                    }
                }
            }
        }
    }

    @Test("Test Stream File Trailing Closure")
    func testStreamFileTrailingClosure() async throws {
        try await withApp { app in
            app.get("file-stream") { req -> Response in
                return try await req.fileio!.streamFile { result in
                    try result.get()
                }
            }
        }
    }

    @Test("Wrong-typed base never falls back to the unique property")
    func testWrongBase() async throws {
        let media = HTTPMediaType(type: "text", subType: "plain")
        _ = media.fileio.streamFile(at: "x")
    }

    @Test("Deep chains are skipped, not guessed")
    func testDeepChain() async throws {
        let holder = Holder()
        _ = try await holder.request.fileio.streamFile(at: "x")
    }
}

struct Holder {
    let request: Request

    init() {}
}
`)

	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}

	calls := map[string]RelationRecord{}
	for _, r := range snapshot.Relations {
		if r.Type == "CALLS" {
			calls[lastSegment(r.FromID)+"->"+lastSegment(r.ToID)] = r
		}
	}

	// Typed-base chain across files, spelled over several lines with a further
	// call after the tail: `request\n.fileio\n.streamFile(...)\n.cachePolicy(...)`.
	// `fileio` is a computed property declared in `extension Request` in the
	// callee's file.
	if r, ok := calls["FileMiddleware.respond->FileIO.streamFile"]; !ok || r.Reason != "method call resolved via typed property of chained receiver" || r.Resolution != "type_inferred" {
		t.Fatalf("typed-base property chain not resolved: %#v", calls)
	}
	// Untyped base (route-handler closure parameter `req`): the hop resolves
	// through the workspace-unique `fileio` property, gated by streamFile
	// existing on its declared type.
	if r, ok := calls["FileTests.testStreamFile->FileIO.streamFile"]; !ok || r.Reason != "chained receiver typed via workspace-unique Swift property" || r.Resolution != "name_only" {
		t.Fatalf("unique-property chain (untyped base) not resolved: %#v", calls)
	}
	// Force-unwrapped hop with a bare trailing closure: `req.fileio!.streamFile { ... }`.
	if _, ok := calls["FileTests.testStreamFileTrailingClosure->FileIO.streamFile"]; !ok {
		t.Fatalf("trailing-closure chain not resolved: %#v", calls)
	}
	// Local bound from a property chain with an array `first` hop
	// (`if let firstRange = contentRange.ranges.first`), calling an extension
	// method on a dotted nested type (HTTPFields.Range.Value): resolves by the
	// method's unique qualified name.
	if r, ok := calls["FileIO.streamFile->HTTPFields.Range.Value.asResponseContentRange"]; !ok || r.Reason != "method call resolved via nested-type property-chain local receiver" {
		t.Fatalf("nested-type chain-bound local not resolved: %#v", calls)
	}
	// Static call on the named type keeps resolving (regression guard for the
	// second vapor outbound miss).
	if _, ok := calls["FileIO.streamFile->HTTPMediaType.fileExtension"]; !ok {
		t.Fatalf("static call on named type not resolved: %#v", calls)
	}
	// The element type of ranges distinguishes two identically named methods.
	if RustEngineEnabled() {
		const want = "HTTPFields.Range.Value.serialize"
		const other = "HTTPFields.ContentRange.Value.serialize"
		for _, name := range []string{want, other} {
			if _, ok := findSymbolByQualifiedName(snapshot.Symbols, name); !ok {
				t.Fatalf("missing nested method %s", name)
			}
		}
		if r, ok := calls["FileIO.streamFile->"+want]; !ok || r.Resolution != "type_inferred" || r.Reason != "method call resolved via nested-type property-chain local receiver" {
			t.Fatalf("nested element method not resolved: %#v", calls)
		}
		if _, ok := calls["FileIO.streamFile->"+other]; ok {
			t.Fatalf("resolved to a different nested Value: %#v", calls)
		}
	} else if _, ok := calls["FileIO.streamFile->Value.serialize"]; ok {
		// The Go rollback engine still has two ambiguous short names.
		t.Fatalf("ambiguous nested-type method guessed: %#v", calls)
	}
	// A typed base whose type does not declare the property never falls back
	// to the workspace-unique property name.
	if _, ok := calls["FileTests.testWrongBase->FileIO.streamFile"]; ok {
		t.Fatalf("wrong-typed base fell back to unique property: %#v", calls)
	}
	// Deep chains (`holder.request.fileio.streamFile(...)`) are skipped.
	if _, ok := calls["FileTests.testDeepChain->FileIO.streamFile"]; ok {
		t.Fatalf("deep chain guessed: %#v", calls)
	}
}

func TestSwiftNestedReceiverPropertyChains(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Nested.swift", `import App
struct Worker {
    func work() {}
}
struct Outer {
    struct Inner { let child: Worker }
    struct Group {
        struct Item { let child: Worker }
    }
    struct NotInner { let child: Worker }
    func short(_ x: Inner) { x.child.work() }
    func partial(_ x: Group.Item) { x.child.work() }
    func full(_ x: Outer.Inner) { x.child.work() }
    func module(_ x: App.Outer.Inner) { x.child.work() }
}
`)
	if RustEngineEnabled() {
		// Both spellings also exist under a different owner. Only the
		// maintained engine distinguishes the two sets of type names.
		writeFile(t, repo, "Other.swift", `struct OtherWorker {
    func work() {}
}
struct Other {
    struct Inner { let child: OtherWorker }
    struct Group { struct Item { let child: OtherWorker } }
    func run(_ x: Inner) { x.child.work() }
}
`)
		// The SwiftPM module name distinguishes two otherwise identical
		// owner paths. The annotation must select the correct field.
		writeFile(t, repo, "Sources/Kit/Model.swift", `struct Model {
    struct Inner { let child: Worker }
}
`)
		writeFile(t, repo, "Sources/Twin/Model.swift", `struct Model {
    struct Inner { let child: OtherWorker }
}
`)
		writeFile(t, repo, "Sources/App/Client.swift", `import Kit
import Twin
func kit(_ x: Kit.Model.Inner) { x.child.work() }
func twin(_ x: Twin.Model.Inner) { x.child.work() }
`)
		writeFile(t, repo, "Owners.swift", `struct Inner { let child: Worker }
struct State { let child: Worker }
struct Store { struct Record {} }
extension Store.Record {
    struct State { let child: OtherWorker }
}
func top(_ x: State) { x.child.work() }
func extended(_ x: Store.Record.State) { x.child.work() }
func local(_ x: Inner) { x.child.work() }
func unrelated(_ x: Foo.Inner) { x.child.work() }
protocol Holder { var child: Worker { get } }
protocol Alternate { var child: OtherWorker? { get set } }
func requiredChild(_ x: Holder) { x.child.work() }
func optionalChild(_ x: Alternate) { x.child?.work() }
`)
	}
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	want := map[string]string{
		"Outer.short":   "Worker.work",
		"Outer.partial": "Worker.work",
		"Outer.full":    "Worker.work",
		"Outer.module":  "Worker.work",
	}
	if RustEngineEnabled() {
		want["Other.run"] = "OtherWorker.work"
		want["kit"] = "Worker.work"
		want["twin"] = "OtherWorker.work"
		want["top"] = "Worker.work"
		want["extended"] = "OtherWorker.work"
		want["local"] = "Worker.work"
		want["unrelated"] = "" // Foo is neither a known target nor an import.
		want["requiredChild"] = "Worker.work"
		want["optionalChild"] = "OtherWorker.work"
	}
	for name, target := range want {
		caller, ok := findSymbolByQualifiedName(snapshot.Symbols, name)
		if !ok {
			t.Fatalf("missing caller %s", name)
		}
		for _, method := range []string{"Worker.work", "OtherWorker.work"} {
			if method == "OtherWorker.work" && !RustEngineEnabled() {
				continue
			}
			worker, ok := findSymbolByQualifiedName(snapshot.Symbols, method)
			if !ok {
				t.Fatalf("missing method %s", method)
			}
			if got := containsRelation(snapshot.Relations, caller.ID, worker.ID, "CALLS"); got != (method == target) {
				t.Errorf("%s -> %s = %t, expected target %q", name, method, got, target)
			}
		}
	}
}

func TestSwiftChainedReceiverCalls(t *testing.T) {
	block := `
        return try await request
            .fileio
            .streamFile(at: absPath, advancedETagComparison: comparison)
            .cachePolicy(cachePolicy)
        req.fileio?.streamFile { result in }
        socket!.channel.close(promise: nil)
        res.body.string.contains(test)
        f().handler.run()
        let text = """
            masked.prop.leakedCall()
            """
`
	chains := swiftChainedReceiverCalls(block)
	byDetail := map[string]swiftChainedCall{}
	for _, c := range chains {
		byDetail[c.Detail] = c
	}
	if _, ok := byDetail["request.fileio.streamFile"]; !ok {
		t.Fatalf("multi-line chain missed: %#v", chains)
	}
	if _, ok := byDetail["req.fileio.streamFile"]; !ok {
		t.Fatalf("optional-chained trailing-closure chain missed: %#v", chains)
	}
	if _, ok := byDetail["socket.channel.close"]; !ok {
		t.Fatalf("force-unwrapped chain missed: %#v", chains)
	}
	for detail := range byDetail {
		switch {
		case strings.Contains(detail, "contains"):
			t.Fatalf("deep chain tail bound as a chain: %#v", chains)
		case strings.Contains(detail, "run"):
			t.Fatalf("call-result receiver bound as a chain base: %#v", chains)
		case strings.Contains(detail, "leakedCall"):
			t.Fatalf("multiline string body leaked a chain site: %#v", chains)
		}
	}
}

// Swift Testing's freestanding macros (`#expect`, `#require`) are Swift 5.9
// macro expansions. The tree-sitter-swift 0.5.0 grammar bundled with
// go-tree-sitter rejected them, so nearly every swift-testing test file
// surfaced as an E_PARSE_ERROR partial failure.
func TestSwiftTestingMacrosParse(t *testing.T) {
	entities, language, status := TreeSitterParser{}.ParseWithStatus("ParserTests.swift", `import Testing

struct ParserTests {
    @Test func parsesValue() throws {
        let value = try #require(Parser.parse("3"))
        #expect(value == 3)
    }
}
`)
	if language != "Swift" {
		t.Fatalf("language = %q", language)
	}
	if status.ParseError {
		t.Fatalf("unexpected parse status: %#v", status)
	}
	found := false
	for _, entity := range entities {
		if entity.Name == "ParserTests.parsesValue" {
			found = true
		}
	}
	if !found {
		t.Fatalf("parsesValue missing from %#v", entities)
	}
}

// A comparison continued onto a line that starts with `==` used to be blanked
// for the 0.5.0 grammar. The blanking also removed the closing parens on that
// line, which the 0.7.4 grammar then reports as a missing `)`.
func TestSwiftLeadingOperatorContinuationParses(t *testing.T) {
	_, language, status := TreeSitterParser{}.ParseWithStatus("ExclusionTests.swift", `struct ExclusionTests {
    @Test func rejectsAmbiguousName() {
        #expect(resolve(["a"], in: paths)
            == .ambiguous(["a": ["x/a", "y/a"]]))
    }
}
`)
	if language != "Swift" {
		t.Fatalf("language = %q", language)
	}
	if status.ParseError {
		t.Fatalf("unexpected parse status: %#v", status)
	}
}

// `@autoclosure() -> T?` has no space before the function type's empty
// parameter list. Masking empty attribute calls (`@Option()`) for the 0.5.0
// grammar also stripped that `()`, leaving an invalid parameter type.
func TestSwiftAttributeBeforeEmptyFunctionTypeParses(t *testing.T) {
	_, language, status := TreeSitterParser{}.ParseWithStatus("TestUtils.swift", `public func assertNil<T>(block: @autoclosure() -> T?, _ message: String? = nil) {
    XCTAssert(block() == nil, message ?? "")
}
`)
	if language != "Swift" {
		t.Fatalf("language = %q", language)
	}
	if status.ParseError {
		t.Fatalf("unexpected parse status: %#v", status)
	}
}

// A matching method name alone cannot distinguish the two shared properties.
// Exercise the full resolver with cross-file declarations and nested bindings.
func TestSwiftScopedReceivers(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Lib.swift", `final class Service {
    static let shared = Service()
    func viaShared() {}
    func viaFactory() {}
    func viaTuple() {}
    func viaIfLet() {}
    func viaGuardLet() {}
    func viaClosure() {}
    func viaStored() {}
    func inside() {}
    func outside() {}
    func storedElement() {}
    func parameterElement() {}
}
func makeService() -> Service { Service() }
enum Color {
    case red
    func describe() {}
}
struct Engine {
    static let shared = Engine.make()
    static func make() -> Engine { Engine() }
    func start() {}
}
`)
	writeFile(t, repo, "Caller.swift", `struct Other {
    static let shared = Other()
    func viaShared() {}
    func inside() {}
    func outside() {}
    func storedElement() {}
    func parameterElement() {}
}
struct Caller {
    let stored = Service()
    private var optional: Service?
    private static func viaSelfStatic() -> Int { 1 }
    private func makeSUT() -> (Int, Service) { (1, Service()) }
    func check() {
        Service.shared.viaShared()
        _ = Self.viaSelfStatic()
        let f = makeService()
        f.viaFactory()
        let (_, s) = makeSUT()
        s.viaTuple()
        if let o = optional { o.viaIfLet() }
        guard let g = optional else { return }
        g.viaGuardLet()
        [stored].forEach { $0.viaClosure() }
        stored.viaStored()
    }
    func scopes(_ item: Other) {
        if let item = optional { item.inside() }
        item.outside()
        [stored].forEach { $0.storedElement() }
        [item].forEach { $0.parameterElement() }
    }
    func other() {
        Other.shared.viaShared()
        Color.red.describe()
        Engine.shared.start()
    }
}
`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Header.PartialFailures) != 0 {
		t.Fatalf("partial failures: %+v", snapshot.Header.PartialFailures)
	}
	calls := map[string]bool{}
	for _, r := range snapshot.Relations {
		if r.Type == "CALLS" {
			calls[lastSegment(r.FromID)+"->"+lastSegment(r.ToID)] = true
		}
	}
	for _, target := range []string{"Service.viaShared", "Caller.viaSelfStatic", "Service.viaFactory",
		"Service.viaTuple", "Service.viaIfLet", "Service.viaGuardLet", "Service.viaClosure", "Service.viaStored"} {
		if !calls["Caller.check->"+target] {
			t.Errorf("missing Caller.check -> %s", target)
		}
	}
	for method, owner := range map[string]string{"inside": "Service", "outside": "Other", "storedElement": "Service", "parameterElement": "Other"} {
		for _, typ := range []string{"Service", "Other"} {
			edge := "Caller.scopes->" + typ + "." + method
			if calls[edge] != (typ == owner) {
				t.Errorf("%s = %v, want owner %s", edge, calls[edge], owner)
			}
		}
	}
	for _, target := range []string{"Other.viaShared", "Color.describe", "Engine.start"} {
		if !calls["Caller.other->"+target] {
			t.Errorf("missing Caller.other -> %s", target)
		}
	}
	if calls["Caller.check->Other.viaShared"] || calls["Caller.other->Service.viaShared"] {
		t.Errorf("wrong static property owner: %v", calls)
	}
}

func TestSwiftReceiverResolutionAcrossBindings(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Dispatch.swift", `class Base { func run() {} }
class Service: Base {
    func convert() -> Other { Other() }
    func chain() -> Service { self }
}
class Maybe: Base { init?(_ n: Int = 0) {} }
class Override: Base { override func run() {} }
func execute() {}
struct Other { func run() {} }
struct Store<T> { func save() {} }
protocol Runner { func dispatch() }
struct Real: Runner { func dispatch() {} }
protocol Shared { func perform() }
struct First: Shared { func perform() {} }
struct Second: Shared { func perform() {} }
protocol Retry { func retry(after delay: Int) }
struct Session: Retry { func retry(after delay: Int) {} }
struct Unrelated { func retry(on queue: Int) {} }
protocol WithDefault { func start() }
extension WithDefault { func start() {} }
func makeRunner() -> any Runner { Real() }
struct Host {
    let value = Other()
    let cast = Service() as Base
    private let runner: Runner
    let optional: (any Runner)?
    static let shared: any Runner = Real()
    let ambiguous: Shared
    let session: Retry
    let concrete: WithDefault
    func upcast() { let value = Service() as Base; value.run() }
    func downcast(_ x: Any) { let value = x as! Service; value.run() }
    func conditional(_ x: Any) { if let value = x as? Base { value.run() } }
    func generic(_ x: Any) { guard let value = x as? Store<Int> else { return }; value.save() }
    func capture() { let f = { [value = Service() as Base] in value.run() }; f() }
    func qualified() { self.cast.run() }
    func explicitInit() { let value = Service.init(); value.run() }
    func identity() { let value = Service().self; value.run() }
    func explicitGeneric() { let item = Store<Int>.init(); item.save() }
    func coalesce(_ fallback: Maybe) { let value = Maybe() ?? fallback; value.run() }
    func commonBase() { let value = Maybe() ?? Service(); value.run() }
    func wrapped() { let value = Optional(Service()) ?? Service(); value.run() }
    func choose(_ flag: Bool) { let value = flag ? Service() : Service(); value.run() }
    func uncertain(_ flag: Bool) { let value = flag ? Service() : Override(); value.run() }
    func convertResult() { let value = Service().convert(); value.run() }
    func chainResult() { let value = Service().chain(); value.run() }
    func aliases() { let a = Service(); let b = a; let c = b; c.run() }
    func literal() { [Other()].forEach { $0.run() } }
    func loop() { for value in [Other()] { value.run() } }
    func pattern(_ x: Any) {
        switch x { case let value as Other: value.run(); default: break }
    }
    func closure() { let value = Service(); let run = { value.run() }; run() }
    func mixed() { do { let execute = {}; execute() }; execute() }
    func property() { self.runner.dispatch() }
    func shadow(_ runner: Other) { self.runner.dispatch() }
    func chained() { self.optional?.dispatch() }
    func forced() { self.optional!.dispatch() }
    func named() { Host.shared.dispatch() }
    func selfType() { Self.shared.dispatch() }
    func factory() { let item = makeRunner(); item.dispatch() }
    func alias() { let item = self.runner; item.dispatch() }
    func element() { [runner].forEach { $0.dispatch() } }
    func existential() { let item = Real() as any Runner; item.dispatch() }
    func unwrapped() { if let item = optional { item.dispatch() } }
    func labeled() { self.session.retry(after: 1) }
    func requirement() { self.ambiguous.perform() }
    func defaultMethod() { self.concrete.start() }
}
`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Header.PartialFailures) != 0 {
		t.Fatalf("partial failures: %+v", snapshot.Header.PartialFailures)
	}
	want := map[string]string{
		"Host.generic": "Store.save", "Host.requirement": "Shared.perform",
		"Host.defaultMethod": "WithDefault.start", "Host.explicitGeneric": "Store.save",
		"Host.mixed": "execute", "Host.labeled": "Session.retry",
	}
	for _, name := range []string{"upcast", "downcast", "conditional", "capture", "qualified", "explicitInit", "identity",
		"coalesce", "commonBase", "wrapped", "choose", "chainResult", "aliases", "closure"} {
		want["Host."+name] = "Base.run"
	}
	for _, name := range []string{"convertResult", "literal", "loop", "pattern"} {
		want["Host."+name] = "Other.run"
	}
	for _, name := range []string{"property", "shadow", "chained", "forced", "named", "selfType", "factory", "alias", "element", "existential", "unwrapped"} {
		want["Host."+name] = "Real.dispatch"
	}
	for _, r := range snapshot.Relations {
		if r.Type != "CALLS" {
			continue
		}
		from, to := lastSegment(r.FromID), lastSegment(r.ToID)
		switch to[strings.LastIndex(to, ".")+1:] {
		case "run", "save", "perform", "start", "dispatch", "execute", "retry":
			if want[from] != to {
				t.Errorf("unexpected call %s -> %s", from, to)
			} else {
				delete(want, from)
			}
			if to == "Session.retry" && r.Resolution != "signature" {
				t.Errorf("expected an argument-label match for %s, got %s", from, r.Resolution)
			}
			if to == "Real.dispatch" && (r.Resolution != "name_only" || r.Confidence > 0.7) {
				t.Errorf("overstated protocol dispatch for %s: %s, %g", from, r.Resolution, r.Confidence)
			}
		}
	}
	if len(want) > 0 {
		t.Errorf("missing receiver calls: %v", want)
	}
}

func TestSwiftLocalTypeReceiverBoundaries(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Local.swift", `struct A { func run() {} }
struct B { func run() {} }
private let source = A()
private let copy = source
private let consume = source
struct Host {
    func outer() { func inner() { copy.run() }; inner() }
    func other() { func nested() { consume.run() }; nested() }
    func nestedType() {
        struct Child { func check() { copy.run() } }
        Child().check()
    }
    func both(_ copy: B) {
        func child(_ copy: A) { copy.run() }
        child(source)
        copy.run()
    }
    func closure() { let f = { copy.run() }; f() }
    func lifecycle(_ copy: B) {
        class Resource {
            let copy = A()
            init() { copy.run() }
            deinit { copy.run() }
            subscript(_ key: Int) -> Int { copy.run(); return key }
        }
        _ = Resource.init()
        copy.run()
    }
}
func outer() {
    let item = A()
    struct Local {
        private let item = B()
        func check() { item.run() }
        func explicit() { self.item.run() }
        func closure() { let f = { item.run() }; f() }
        func nested() { func inside() { item.run() }; inside() }
        func local() { let item = A(); item.run() }
    }
    func capture() { item.run() }
    item.run()
}
func parameter(_ item: A) {
    class LocalClass {
        let item = B()
        func method() { item.run() }
    }
    item.run()
}
func optional(_ candidate: A?) {
    if let item = candidate {
        enum LocalEnum {
            static let item = B()
            static func member() { item.run() }
        }
        item.run()
    }
}
`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Header.PartialFailures) != 0 {
		t.Fatalf("partial failures: %+v", snapshot.Header.PartialFailures)
	}
	subscript, ok := findSymbolByQualifiedName(snapshot.Symbols, "Resource.subscript")
	if !ok || subscript.Signature != "subscript(_ key: Int) -> Int" {
		t.Errorf("unexpected subscript signature %q", subscript.Signature)
	}
	want := map[string]string{
		"outer": "A.run", "capture": "A.run", "parameter": "A.run", "optional": "A.run",
		"Local.check": "B.run", "Local.explicit": "B.run", "Local.closure": "B.run",
		"Local.nested.inside": "B.run", "Local.local": "A.run",
		"LocalClass.method": "B.run", "LocalEnum.member": "B.run",
		"Host.outer.inner": "A.run", "Host.other.nested": "A.run", "Child.check": "A.run",
		"Host.both": "B.run", "Host.both.child": "A.run", "Host.closure": "A.run",
		"Host.lifecycle": "B.run", "Resource.init": "A.run", "Resource.deinit": "A.run",
		"Resource.subscript": "A.run",
	}
	for _, r := range snapshot.Relations {
		if r.Type != "CALLS" || !strings.HasSuffix(r.ToID, ".run") {
			continue
		}
		from, to := lastSegment(r.FromID), lastSegment(r.ToID)
		if want[from] != to {
			t.Errorf("unexpected call %s -> %s", from, to)
		} else {
			delete(want, from)
		}
	}
	if len(want) != 0 {
		t.Errorf("missing calls: %v", want)
	}
}

func TestSwiftMultiBindingInitializers(t *testing.T) {
	repo := t.TempDir()
	const source = `struct Service {}
struct Other {}
func makeService(_ x: Int, _ y: Int) -> Service { Service() }
func makeOther() -> Other { Other() }
struct Single {
    let pending: Service
    let fast = makeService(3, 4)
    let slow = makeOther()
    let typed: Service = makeService(3, 4)
}
struct Holder {
    let pending: Service, deferred: Other
    let typed: Service = makeService(3, 4), unused = 1
    let first = Service(), second = Service()
    let left = Service(), right = Other()
    let fast = makeService(3, 4), slow = makeOther()
    let one: Service = makeService(
        1, 2
    ), two = makeOther()
}
`
	hashes := func(src string) map[string]string {
		t.Helper()
		writeFile(t, repo, "Fields.swift", src)
		snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
		if err != nil {
			t.Fatal(err)
		}
		if len(snapshot.Header.PartialFailures) != 0 {
			t.Fatalf("partial failures: %+v", snapshot.Header.PartialFailures)
		}
		want := map[string]string{
			"Holder.typed": "CALLS makeService",
			"Holder.first": "CONSTRUCTS Service", "Holder.second": "CONSTRUCTS Service",
			"Holder.left": "CONSTRUCTS Service", "Holder.right": "CONSTRUCTS Other",
			"Holder.fast": "CALLS makeService", "Holder.slow": "CALLS makeOther",
			"Holder.one": "CALLS makeService", "Holder.two": "CALLS makeOther",
		}
		for _, r := range snapshot.Relations {
			from := lastSegment(r.FromID)
			if !strings.HasPrefix(from, "Holder.") || (r.Type != "CALLS" && r.Type != "CONSTRUCTS") {
				continue
			}
			if got := r.Type + " " + lastSegment(r.ToID); got != want[from] {
				t.Errorf("unexpected %s -> %s", from, got)
			} else {
				delete(want, from)
			}
		}
		if len(want) > 0 {
			t.Errorf("missing field calls: %v", want)
		}
		result := map[string]string{}
		for _, s := range snapshot.Symbols {
			if s.Kind != "field" {
				continue
			}
			if s.QualifiedName == "Holder.one" && (s.EndLine != s.StartLine+2 || s.Signature != "one Service") {
				t.Errorf("multiline field: %d-%d, %q", s.StartLine, s.EndLine, s.Signature)
			}
			result[s.QualifiedName] = s.BodyHash
		}
		return result
	}
	before := hashes(source)
	after := hashes(strings.ReplaceAll(source, "3, 4", "3, 5"))
	for _, name := range []string{"fast", "slow", "typed", "pending"} {
		for _, snapshot := range []map[string]string{before, after} {
			single, multi := snapshot["Single."+name], snapshot["Holder."+name]
			if single == "" || single != multi {
				t.Errorf("splitting the declaration changed %s: %q vs %q", name, single, multi)
			}
		}
		field := "Holder." + name
		if changed := before[field] != after[field]; changed != (name == "fast" || name == "typed") {
			t.Errorf("%s hash changed = %v", field, changed)
		}
	}
}

func TestSwiftMultiBindingReceivers(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Multi.swift", `struct Service { init?() {}; func run() {} }
struct Other { func run() {} }
func make() -> Service? { Service() }
private let first = Other(), second = Service()!
func globals() { second.run() }
struct Caller {
    let item = Other()
    let second = Service()!
    let a = Other(), b = Service()!
    let left: Other = .init(), right: Service = .init()!
    func typedFields() { right.run() }
    func fields() { b.run() }
    func forced() { let item = Service()!; item.run() }
    func factory() { let item = make()!; item.run() }
    func shadow() { let unused = 0, second = Other(); second.run(); _ = unused }
    func multi() { let unused = 0, item = Service()!; item.run(); _ = unused }
    func last() { let unused = 0, item: Service = .init()!; item.run(); _ = unused }
    func both() { let one = Other(), two = Service()!; one.run(); two.run() }
    func earlier() { let item = Service()!, unused: Void = item.run(); _ = unused }
}
`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Header.PartialFailures) != 0 {
		t.Fatalf("partial failures: %+v", snapshot.Header.PartialFailures)
	}
	fields := map[string]string{}
	for _, symbol := range snapshot.Symbols {
		if symbol.Kind == "field" {
			fields[symbol.QualifiedName] = symbol.Signature
		}
	}
	if fields["Caller.left"] != "left Other" || fields["Caller.right"] != "right Service" {
		t.Errorf("incorrect field annotations: %v", fields)
	}
	want := map[string]bool{
		"globals->Service.run":            true,
		"Caller.fields->Service.run":      true,
		"Caller.typedFields->Service.run": true,
		"Caller.forced->Service.run":      true,
		"Caller.factory->Service.run":     true,
		"Caller.shadow->Other.run":        true,
		"Caller.multi->Service.run":       true,
		"Caller.last->Service.run":        true,
		"Caller.earlier->Service.run":     true,
		"Caller.both->Other.run":          true,
		"Caller.both->Service.run":        true,
	}
	for _, r := range snapshot.Relations {
		if r.Type != "CALLS" || !strings.HasSuffix(lastSegment(r.ToID), ".run") {
			continue
		}
		call := lastSegment(r.FromID) + "->" + lastSegment(r.ToID)
		if !want[call] {
			t.Errorf("unexpected call %s", call)
		}
		delete(want, call)
	}
	if len(want) > 0 {
		t.Errorf("missing calls: %v", want)
	}
}

func TestSwiftCaptureReceivers(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Closure.swift", `class Service { func run() {} }
class Other { func run() {} }
func makeOther() -> Other { Other() }
func perform(_ work: () -> Void) { work() }
class Caller {
    let item = Service()
    func constructor() { perform { [item = Other()] in item.run() } }
    func factory() { perform { [item = makeOther()] in item.run() } }
    func weakRef(_ other: Other) { perform { [weak item = other] in item?.run() } }
    func shorthand(_ item: Other) { perform { [item] in item.run() } }
    func multiple(_ other: Other) { perform { [unowned self, item = other] in item.run(); _ = self } }
    func nested() { perform { [item = Other()] in perform { item.run() } } }
    func fromSelf() { perform { [target = self.item] in target.run() } }
    func outside() { perform { [item = Other()] in _ = item }; item.run() }
    func explicit() { perform { [item = Other()] in self.item.run(); _ = item } }
}
`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Header.PartialFailures) != 0 {
		t.Fatalf("partial failures: %+v", snapshot.Header.PartialFailures)
	}
	want := map[string]string{
		"Caller.constructor": "Other.run", "Caller.factory": "Other.run",
		"Caller.weakRef": "Other.run", "Caller.shorthand": "Other.run",
		"Caller.multiple": "Other.run", "Caller.nested": "Other.run",
		"Caller.outside": "Service.run", "Caller.explicit": "Service.run",
		"Caller.fromSelf": "Service.run",
	}
	for _, r := range snapshot.Relations {
		if r.Type != "CALLS" || !strings.HasSuffix(lastSegment(r.ToID), ".run") {
			continue
		}
		from, to := lastSegment(r.FromID), lastSegment(r.ToID)
		if want[from] != to {
			t.Errorf("unexpected call %s -> %s", from, to)
		} else {
			delete(want, from)
		}
	}
	if len(want) > 0 {
		t.Errorf("missing calls: %v", want)
	}
}

func TestSwiftAwaitedReceivers(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Async.swift", `struct Service { func run() {} }
struct Other { func run() {} }
func makeService() async -> Service { Service() }
func fetch() async throws -> Service { Service() }
func sync() throws -> Service { Service() }
func makePair() async -> (Int, Service) { (1, Service()) }
struct Caller {
    let service = Other()
    func plain() async { let service = await makeService(); service.run() }
    func throwing() async throws { let service = try await fetch(); service.run() }
    func optional() async { let service = try? await fetch(); service?.run() }
    func forced() async { let service = try! await fetch(); service.run() }
    func synchronous() throws { let service = try sync(); service.run() }
    func tuple() async { let (_, service) = await makePair(); service.run() }
    func unwrapped() async { if let service = try? await fetch() { service.run() } }
    func guarded() async { guard let service = try? await fetch() else { return }; service.run() }
    func grouped() async { let service = (await makeService()); service.run() }
}
`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Header.PartialFailures) != 0 {
		t.Fatalf("partial failures: %+v", snapshot.Header.PartialFailures)
	}
	calls := map[string]bool{}
	for _, r := range snapshot.Relations {
		if r.Type != "CALLS" {
			continue
		}
		switch lastSegment(r.ToID) {
		case "Service.run":
			calls[lastSegment(r.FromID)] = true
		case "Other.run":
			t.Errorf("%s used the shadowed property", r.FromID)
		}
	}
	for _, name := range []string{"plain", "throwing", "optional", "forced", "synchronous", "tuple", "unwrapped", "guarded", "grouped"} {
		if !calls["Caller."+name] {
			t.Errorf("missing Caller.%s -> Service.run", name)
		}
	}
}

func TestSwiftProtocolAndFileReceivers(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Call.swift", `struct Box {
    let service = Other()
    let external = Other()
    func member() { service.send() }
    func localAlias() { let value = service; value.send() }
    func fileAlias() { alias.send() }
    func chainedAlias() { let value = chained; value.send() }
    func conditionalAlias() { selected.send() }
    func unknownAlias() { externalAlias.send() }
}
protocol Runner { func run() }
struct Service: Runner {
    func run() {}
    func send() {}
}
struct Other { func send() {} }
private let service = Service()
private let alias = service
private let chained = alias
private let selected = Bool.random() ? service : alias
private let externalAlias = external
func check() { service.send() }
func existential(_ value: any Runner) { value.run() }
func opaque(_ value: some Runner) { value.run() }
func optional(_ value: (any Runner)?) { value?.run() }
func annotation(_ source: Service) { let value: any Runner = source; value.run() }
func shadow(_ service: Other) { service.send() }
func local() { let service = Other(); service.send() }
func forward() { later.send() }
private let later: Service = Service()
func closure(_ items: [Service]) {
    items.forEach { (value: any Runner) in value.run() }
}
func makeService() -> Service { Service() }
private let factory = makeService()
func useFactory() { factory.send() }
`)
	writeFile(t, repo, "Other.swift", `private let service = Other()
let external = (send: {}, id: 1)
func separate() { service.send() }
`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Header.PartialFailures) != 0 {
		t.Fatalf("partial failures: %+v", snapshot.Header.PartialFailures)
	}
	want := map[string]string{
		"existential": "Service.run", "opaque": "Service.run",
		"optional": "Service.run", "annotation": "Service.run",
		"closure": "Service.run", "useFactory": "Service.send",
		"check": "Service.send", "forward": "Service.send",
		"shadow": "Other.send", "local": "Other.send",
		"Box.member": "Other.send", "separate": "Other.send",
		"Box.localAlias": "Other.send", "Box.fileAlias": "Service.send",
		"Box.chainedAlias": "Service.send", "Box.conditionalAlias": "Service.send",
	}
	for _, r := range snapshot.Relations {
		if r.Type != "CALLS" {
			continue
		}
		from, to := lastSegment(r.FromID), lastSegment(r.ToID)
		if !strings.HasSuffix(to, ".run") && !strings.HasSuffix(to, ".send") {
			continue
		}
		if want[from] != to {
			t.Errorf("unexpected call %s -> %s", from, to)
		} else {
			delete(want, from)
		}
	}
	if len(want) > 0 {
		t.Errorf("missing calls: %v", want)
	}
}

func TestSwiftEnclosingPropertyReceivers(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Host.swift", `struct Service { func run() {} }
struct Other { func run() {} }
class Host {
    static let shared = Service()
    static let optional: Service? = nil
    static let items: [Service] = []
    let local = Other()
    static func check() { shared.run() }
    static func viaSelf() { self.shared.run() }
    static func scoped() { do { let shared: Other = Other(); _ = shared }; shared.run() }
    static func localShadow() { let shared = Other(); self.shared.run(); _ = shared }
    class func inherited() { shared.run() }
    static func alias() { if let target = optional { target.run() } }
    static func explicit() { if let target = self.optional { target.run() } }
    static func iteration() { items.forEach { $0.run() } }
    static func shadow(_ shared: Other) { shared.run() }
    func instance() { local.run() }
    func instanceScoped() { do { let local: Service = Service(); _ = local }; local.run() }
    func instanceSelf(_ local: Service) { self.local.run() }
    static func outer() {
        func inner() { shared.run() }
        inner()
    }
}
`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Header.PartialFailures) != 0 {
		t.Fatalf("partial failures: %+v", snapshot.Header.PartialFailures)
	}
	want := map[string]string{
		"Host.check": "Service.run", "Host.inherited": "Service.run",
		"Host.viaSelf": "Service.run", "Host.localShadow": "Service.run",
		"Host.scoped": "Service.run", "Host.outer.inner": "Service.run",
		"Host.alias": "Service.run", "Host.explicit": "Service.run",
		"Host.iteration": "Service.run", "Host.shadow": "Other.run",
		"Host.instance": "Other.run", "Host.instanceScoped": "Other.run",
		"Host.instanceSelf": "Other.run",
	}
	for _, r := range snapshot.Relations {
		if r.Type != "CALLS" || !strings.HasSuffix(lastSegment(r.ToID), ".run") {
			continue
		}
		from, to := lastSegment(r.FromID), lastSegment(r.ToID)
		if want[from] != to {
			t.Errorf("unexpected call %s -> %s", from, to)
		} else {
			delete(want, from)
		}
	}
	if len(want) != 0 {
		t.Errorf("missing property calls: %v", want)
	}
}

func TestSwiftGenericReceivers(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Storage.swift", `struct Storage<T> { func run() {} }
struct Outer<T> {
    struct Inner<U> { func run() {} }
}
func make() -> Storage<Int> { Storage<Int>() }
func parameter(_ store: Storage<Int>) { store.run() }
func qualified(_ store: Outer<String>.Inner<Int>?) { store?.run() }
func elements(_ stores: [Storage<Int>]) { stores.forEach { $0.run() } }
func factory() { let store = make(); store.run() }
struct Caller {
    let store = Storage<Int>()
    func property() { store.run() }
}
`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Header.PartialFailures) != 0 {
		t.Fatalf("partial failures: %+v", snapshot.Header.PartialFailures)
	}
	want := map[string]string{
		"parameter": "Storage.run", "qualified": "Outer.Inner.run",
		"elements": "Storage.run", "factory": "Storage.run", "Caller.property": "Storage.run",
	}
	for _, r := range snapshot.Relations {
		if r.Type == "CALLS" && strings.HasSuffix(lastSegment(r.ToID), ".run") {
			from, to := lastSegment(r.FromID), lastSegment(r.ToID)
			if want[from] != to {
				t.Errorf("unexpected call %s -> %s", from, to)
			}
			delete(want, from)
		}
	}
	if len(want) > 0 {
		t.Errorf("missing generic calls: %v", want)
	}
}

func TestSwiftConditionReceivers(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Conditions.swift", `struct First {
    func ready() -> Bool { true }
    func fallback() {}
}
struct Second {
    func ready() -> Bool { true }
    func run() {}
}
struct Caller {
    let item = First()
    func conditional(_ maybe: Second?) {
        if let item = maybe, item.ready() { item.run() } else { item.fallback() }
    }
    func guarded(_ maybe: Second?) {
        guard let item = maybe, item.ready() else { item.fallback(); return }
        item.run()
    }
    func repeated(_ maybe: Second?) {
        while let item = maybe, item.ready() { item.run(); break }
        item.fallback()
    }
    func filtering(_ items: [Second]) {
        for item in items where item.ready() { item.run() }
        item.fallback()
    }
}
`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Header.PartialFailures) != 0 {
		t.Fatalf("partial failures: %+v", snapshot.Header.PartialFailures)
	}
	calls := map[string]bool{}
	for _, r := range snapshot.Relations {
		if r.Type == "CALLS" {
			from, to := lastSegment(r.FromID), lastSegment(r.ToID)
			if to == "First.ready" {
				t.Errorf("%s used the shadowed property", from)
			}
			calls[from+"->"+to] = true
		}
	}
	for _, caller := range []string{"conditional", "guarded", "repeated", "filtering"} {
		for _, target := range []string{"Second.ready", "Second.run", "First.fallback"} {
			if !calls["Caller."+caller+"->"+target] {
				t.Errorf("missing Caller.%s -> %s", caller, target)
			}
		}
	}
}

func TestSwiftStoredPropertyOverloads(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Store.swift", `struct Store {
    func save(_ id: Int) {}
    func save(_ id: Int, _ label: String) {}
    func find(_ value: Int) {}
    func find(_ value: String) {}
    func update(_ id: Int) {}
    func update(_ id: Int, _ count: Int = 0) {}
    func add(_ id: Int) {}
    func add(_ id: Int, _ values: String...) {}
    func load(key: String) {}
    func load(token: String, force: Bool = false) {}
    func load(id: Int) {}
}
struct Caller {
    let store: Store
    func parameter(_ target: Store) { target.load(id: 1) }
    func defaulted() { store.load(token: "one") }
    func check() {
        store.save(1, "one")
        store.find(1)
        store.update(1)
        store.add(1)
        store.load(id: 1)
    }
}
`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Header.PartialFailures) != 0 {
		t.Fatalf("partial failures: %+v", snapshot.Header.PartialFailures)
	}
	signatures := map[string]string{}
	for _, s := range snapshot.Symbols {
		if strings.HasPrefix(s.QualifiedName, "Store.") && s.Kind == "method" {
			signatures[s.ID] = s.Signature
		}
	}
	if len(signatures) != 11 {
		t.Fatalf("expected eleven overloads, got %v", signatures)
	}
	want := map[string]bool{
		"Caller.check->func save(_ id: Int, _ label: String)":             true,
		"Caller.check->func load(id: Int)":                                true,
		"Caller.parameter->func load(id: Int)":                            true,
		"Caller.defaulted->func load(token: String, force: Bool = false)": true,
	}
	for _, r := range snapshot.Relations {
		if r.Type != "CALLS" || signatures[r.ToID] == "" {
			continue
		}
		call := lastSegment(r.FromID) + "->" + signatures[r.ToID]
		if !want[call] {
			t.Errorf("unexpected overload: %s", call)
		}
		delete(want, call)
	}
	if len(want) > 0 {
		t.Errorf("missing overloads: %v", want)
	}
}

func TestSwiftShadowedReceivers(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Bindings.swift", `struct Service {
    func run() {}
}
struct Other: Error {
    func run() {}
}
extension Error { func run() {} }
protocol Runnable { func run() }
struct Box { let optional: Other? }
enum ResultItem { case value(Other) }
func fail() throws {}
func load() -> Other? { nil }
func fetch() throws -> Other { Other() }
func make(_ n: Int) -> (Int, Other) { (n, Other()) }
func make(_ s: String) -> (Int, Service) { (0, Service()) }
struct Caller {
    let item = Service()
    let error = Service()
    let optional: Service?
    func loop(_ items: [Other]) { for item in items { item.run() } }
    func ambiguousFactory() { let (_, result) = make(1); result.run() }
    func sibling(_ items: [Other]) {
        do { let item: Service = Service(); _ = item }
        for item in items { item.run() }
    }
    func nestedLoop(_ items: [Other]) {
        let item = Service()
        for item in items { item.run() }
    }
    func closure(_ items: [Other]) { items.map { item in item.run() } }
    func typed(_ items: [Other]) { items.map { (item: Other) in item.run() } }
    func condition(_ item: Service) { if let item = try? fetch() { item.run() } }
    func member(_ other: Box) { if let item = other.optional { item.run() } }
    func guardBinding() { guard let item = load() else { return }; item.run() }
    func repeatBinding() { while let item = load() { item.run() } }
    func tuple() { let (item, _) = (Other(), 1); item.run() }
    func handler() { do { try fail() } catch let item { item.run() } }
    func implicit() { do { try fail() } catch { error.run() } }
    func choice(_ result: ResultItem) { switch result { case let .value(item): item.run() } }
    func match(_ result: ResultItem) { if case let .value(item) = result { item.run() } }
    func generic<T: Runnable>(_ item: T) { item.run() }
    func outer() {
        let item = Service()
        func inner(_ item: Other) { item.run() }
        inner(Other())
    }
    func explicit() {
        let optional = Other()
        if let value = self.optional { value.run() }
    }
}
`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Header.PartialFailures) != 0 {
		t.Fatalf("partial failures: %+v", snapshot.Header.PartialFailures)
	}
	var explicit, inner, typed bool
	for _, r := range snapshot.Relations {
		if r.Type != "CALLS" {
			continue
		}
		from, to := lastSegment(r.FromID), lastSegment(r.ToID)
		if to == "Service.run" {
			if from != "Caller.explicit" {
				t.Errorf("shadowed property or outer local used in %s", from)
			}
			explicit = explicit || from == "Caller.explicit"
		}
		if from == "Caller.ambiguousFactory" && strings.HasSuffix(to, ".run") {
			t.Errorf("inferred %s from an ambiguous factory", to)
		}
		if to == "Other.run" {
			if from == "Caller.outer" {
				t.Error("attributed the nested function's call to its enclosing method")
			}
			if from == "Caller.explicit" {
				t.Error("self.optional resolved to local")
			}
			inner = inner || from == "Caller.outer.inner"
			typed = typed || from == "Caller.typed"
		}
	}
	if !explicit || !inner || !typed {
		t.Errorf("explicit property = %v, nested parameter = %v, closure parameter = %v", explicit, inner, typed)
	}
}

func TestSwiftReceiverFallbackAfterParseError(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "Broken.swift", `struct Store { func save() {} }
struct Other { func save() {} }
struct Inferred {
    private let store = Store()
    private static let shared = Store()
    func check() { store.save() }
    static func checkStatic() { shared.save() }
}
struct Different {
    private let store = Other()
    func check() { store.save() }
}
struct Caller {
    private let store: Store
    private static let shared: Store = Store()
    static func staticProperty() { shared.save() }
    func property() { store.save() }
    func parameter(_ target: Store) { target.save() }
    func local() { let target: Store = Store(); target.save() }
    func chain(_ other: Caller) { other.store.save() }
}
func broken(
`)
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	parsedWithError := false
	for _, failure := range snapshot.Header.PartialFailures {
		if failure.Code == "E_PARSE_ERROR" && failure.FilePath == "Broken.swift" {
			parsedWithError = true
		}
	}
	if !parsedWithError {
		t.Fatalf("expected Swift parse diagnostic, got %v", snapshot.Header.PartialFailures)
	}
	calls := map[string]string{}
	for _, r := range snapshot.Relations {
		if r.Type == "CALLS" && strings.HasSuffix(r.ToID, ".save") {
			from, to := lastSegment(r.FromID), lastSegment(r.ToID)
			if prev := calls[from]; prev != "" {
				t.Errorf("multiple save targets for %s: %s and %s", from, prev, to)
			}
			calls[from] = to
		}
	}
	for caller, want := range map[string]string{
		"Caller.property": "Store.save", "Caller.staticProperty": "Store.save",
		"Caller.parameter": "Store.save", "Caller.local": "Store.save", "Caller.chain": "Store.save",
		"Inferred.check": "Store.save", "Inferred.checkStatic": "Store.save", "Different.check": "Other.save",
	} {
		if got := calls[caller]; got != want {
			t.Errorf("%s after parse error: got %q, want %q", caller, got, want)
		}
	}
}
