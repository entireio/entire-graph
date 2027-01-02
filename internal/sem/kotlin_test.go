package sem

import (
	"strings"
	"testing"
)

// Kotlin call idioms the generic scanners miss (evidence: on square/okhttp the
// focus method RealWebSocket.failWebSocket resolved all inbound but zero
// outbound CALLS edges): property receivers typed by constructor val/var
// parameters, class-body declarations and factory initializers; trailing
// lambda calls (`taskQueue.execute { ... }`); safe calls (`writer?.close()`);
// and top-level extension functions (`fun Closeable.closeQuietly()`).
func TestKotlinReceiverCallIdioms(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "okhttp3/internal/ws/RealWebSocket.kt", `package okhttp3.internal.ws

import okhttp3.WebSocketListener
import okhttp3.internal.closeQuietly
import okhttp3.internal.concurrent.TaskRunner

class RealWebSocket(
  taskRunner: TaskRunner,
  internal val listener: WebSocketListener,
) {
  /** Used for writes, pings, and close timeouts. */
  private var taskQueue = taskRunner.newQueue()

  /** Null until this web socket is connected. */
  private var writer: WebSocketWriter? = null

  fun failWebSocket(
    e: Exception,
    isWriter: Boolean = false,
  ) {
    val writerToClose: WebSocketWriter?
    synchronized(this) {
      writerToClose = this.writer
      this.writer = null
      if (!isWriter && writerToClose != null) {
        // Trailing lambda: no parentheses after the argument list at all.
        taskQueue.execute {
          writerToClose.closeQuietly()
        }
      }
      taskQueue.shutdown()
    }
    listener.onFailure(this, e)
    writerToClose?.closeQuietly()
  }
}
`)
	writeFile(t, repo, "okhttp3/internal/ws/WebSocketWriter.kt", `package okhttp3.internal.ws

import java.io.Closeable

class WebSocketWriter(
  private val isClient: Boolean,
) : Closeable {
  override fun close() {
  }
}
`)
	writeFile(t, repo, "okhttp3/internal/concurrent/TaskQueue.kt", `package okhttp3.internal.concurrent

class TaskQueue internal constructor(
  internal val taskRunner: TaskRunner,
) {
  fun execute(block: () -> Unit) {
  }

  fun shutdown() {
  }
}
`)
	writeFile(t, repo, "okhttp3/internal/concurrent/TaskRunner.kt", `package okhttp3.internal.concurrent

class TaskRunner {
  fun newQueue(): TaskQueue {
    return TaskQueue(this)
  }
}
`)
	writeFile(t, repo, "okhttp3/WebSocketListener.kt", `package okhttp3

abstract class WebSocketListener {
  open fun onFailure(
    webSocket: RealWebSocket,
    t: Throwable,
  ) {
  }
}
`)
	writeFile(t, repo, "okhttp3/internal/Util.kt", `package okhttp3.internal

import java.io.Closeable
import java.net.ServerSocket

fun Closeable.closeQuietly() {
}

internal fun ServerSocket.closeQuietly() {
}
`)

	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}

	symbolsByID := map[string]SymbolRecord{}
	for _, s := range snapshot.Symbols {
		symbolsByID[s.ID] = s
	}
	calls := map[string]RelationRecord{}
	for _, r := range snapshot.Relations {
		if r.Type == "CALLS" {
			calls[lastSegment(r.FromID)+"->"+lastSegment(r.ToID)] = r
		}
	}

	// Trailing-lambda call on a property typed by its factory initializer
	// (`private var taskQueue = taskRunner.newQueue()` + the workspace-unique
	// `fun newQueue(): TaskQueue` declared return type).
	if r, ok := calls["RealWebSocket.failWebSocket->TaskQueue.execute"]; !ok || r.Reason != "method call resolved via typed property receiver" {
		t.Fatalf("trailing-lambda property-receiver call not resolved: %#v", calls)
	}
	// Parenthesized call on the same factory-typed property.
	if r, ok := calls["RealWebSocket.failWebSocket->TaskQueue.shutdown"]; !ok || r.Resolution != "type_inferred" {
		t.Fatalf("property-receiver call not resolved: %#v", calls)
	}
	// Property receiver typed by a primary-constructor val parameter, target an
	// abstract class's open method.
	if r, ok := calls["RealWebSocket.failWebSocket->WebSocketListener.onFailure"]; !ok || r.Reason != "method call resolved via typed property receiver" {
		t.Fatalf("constructor-val property-receiver call not resolved: %#v", calls)
	}
	// Safe call (`writerToClose?.closeQuietly()`) on a declared-type local
	// resolving to the Closeable extension function: the receiver's class
	// header spells `: Closeable`, which disambiguates from the ServerSocket
	// overload in the same file.
	var extensionCall RelationRecord
	found := false
	for _, r := range snapshot.Relations {
		if r.Type == "CALLS" && lastSegment(r.FromID) == "RealWebSocket.failWebSocket" && symbolsByID[r.ToID].Name == "closeQuietly" {
			extensionCall = r
			found = true
		}
	}
	if !found || extensionCall.Reason != "call resolved to Kotlin extension function matching the receiver type" {
		t.Fatalf("extension-function call not resolved: %#v", calls)
	}
	if sig := symbolsByID[extensionCall.ToID].Signature; !strings.Contains(sig, "Closeable.closeQuietly") {
		t.Fatalf("extension call resolved to the wrong overload: %q", sig)
	}
}

// A trailing-lambda call with no receiver (`runTask { ... }`) resolves like any
// bare call; an unknown-typed receiver resolves to an extension function only
// when the name is workspace-unique.
func TestKotlinBareLambdaAndUniqueExtensionCalls(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "app/Tasks.kt", `package app

fun runTask(block: () -> Unit) {
}

fun Reporter.flushQuietly() {
}

class Reporter {
  fun report() {
    runTask {
      println("reporting")
    }
  }
}

class Session(
  private val factory: Factory,
) {
  fun close() {
    val reporter = factory.build()
    reporter.flushQuietly()
  }
}

class Factory {
  fun build() = Reporter()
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
	// Bare trailing-lambda call, no parentheses anywhere.
	if _, ok := calls["Reporter.report->runTask"]; !ok {
		t.Fatalf("bare trailing-lambda call not resolved: %#v", calls)
	}
	// `reporter` has no inferable type (the factory method's return type is
	// implicit), so the extension call resolves by workspace-unique name only.
	if r, ok := calls["Session.close->flushQuietly"]; !ok || r.Resolution != "name_only" {
		t.Fatalf("unique extension-function call not resolved: %#v", calls)
	}
}

// Implicit-extension-receiver call idioms (evidence: on ktor the focus
// extension function ApplicationCall.resolveResource resolved 0/4 inbound
// edges): a bare call inside a `fun R.name(...)` body dispatches on the
// extension receiver R; a lambda parameter is typed by the callee's declared
// function-type parameter; a bare receiver inside an extension body may be a
// property of R declared in another file; and `base.property.method(...)`
// chains type the terminal call through the property's declared type.
func TestKotlinImplicitExtensionReceiverCalls(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "server/PipelineCall.kt", `package server

public interface ApplicationCall : CoroutineScope {
    public val application: Application
}
`)
	writeFile(t, repo, "server/Application.kt", `package server

public class Application {
}
`)
	writeFile(t, repo, "server/StaticContentResolution.kt", `package server

public fun ApplicationCall.resolveResource(
    path: String,
    resourcePackage: String? = null
): ReadChannelContent? {
    return null
}

internal fun Application.resolveResource(
    path: String,
    mimeResolve: (URL) -> ContentType
): ReadChannelContent? {
    return null
}
`)
	writeFile(t, repo, "server/ApplicationResponseFunctionsJvm.kt", `package server

public suspend fun ApplicationCall.respondResource(resourcePath: String) {
    val message = resolveResource(resourcePath) ?: throw IllegalArgumentException(
        "Resource not found: $resourcePath"
    )
}
`)
	writeFile(t, repo, "server/StatusPages.kt", `package server

public class StatusPagesConfig {
    public fun status(
        vararg status: HttpStatusCode,
        handler: suspend (ApplicationCall, HttpStatusCode) -> Unit
    ) {
    }

    public fun status(
        vararg status: HttpStatusCode,
        handler: suspend StatusContext.(HttpStatusCode) -> Unit
    ) {
    }
}

public class HttpStatusCode {
}

public class StatusContext {
}
`)
	writeFile(t, repo, "server/Decoy.kt", `package server

class Monitor {
    fun status(handler: (Monitor) -> Unit) {
    }
}
`)
	writeFile(t, repo, "server/StatusPagesJvm.kt", `package server

public fun StatusPagesConfig.statusFile(vararg code: HttpStatusCode, filePattern: String) {
    status(*code) { call, status ->
        val message = call.resolveResource(filePattern)
    }
}
`)
	writeFile(t, repo, "server/PreCompressed.kt", `package server

internal fun bestCompressionFit(
    call: ApplicationCall,
    resource: String,
    contentType: (URL) -> ContentType
): CompressedResource? {
    val resolved = call.application.resolveResource(resource) { url ->
        contentType(url)
    }
    return null
}

internal suspend fun ApplicationCall.respondStaticResource(requestedResource: String) {
    val content = application.resolveResource(
        path = requestedResource,
        mimeResolve = contentType
    )
}
`)

	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	symbolsByID := map[string]SymbolRecord{}
	for _, s := range snapshot.Symbols {
		symbolsByID[s.ID] = s
	}
	// resolveResourceTarget returns the resolveResource overload the caller
	// resolved to, identified by its declared extension receiver.
	resolveResourceTarget := func(caller string) string {
		for _, r := range snapshot.Relations {
			if r.Type != "CALLS" || !strings.Contains(r.FromID, ":"+caller) {
				continue
			}
			to := symbolsByID[r.ToID]
			if to.Name != "resolveResource" {
				continue
			}
			if strings.Contains(to.Signature, "ApplicationCall.resolveResource") {
				return "ApplicationCall"
			}
			if strings.Contains(to.Signature, "Application.resolveResource") {
				return "Application"
			}
			return to.Signature
		}
		return ""
	}
	// Bare call in an extension body resolves type-directed to the
	// ApplicationCall overload, not the Application one.
	if got := resolveResourceTarget("respondResource"); got != "ApplicationCall" {
		t.Fatalf("respondResource bare call resolved to receiver %q, want ApplicationCall", got)
	}
	// Lambda parameter `call` typed by the callee's declared function-type
	// parameter; the callee itself resolves as a member of the enclosing
	// extension receiver despite the same-named decoy method.
	if got := resolveResourceTarget("statusFile"); got != "ApplicationCall" {
		t.Fatalf("statusFile lambda-param call resolved to receiver %q, want ApplicationCall", got)
	}
	statusMemberCall := false
	for _, r := range snapshot.Relations {
		if r.Type == "CALLS" && strings.Contains(r.FromID, ":statusFile") && symbolsByID[r.ToID].QualifiedName == "StatusPagesConfig.status" {
			statusMemberCall = true
		}
	}
	if !statusMemberCall {
		t.Fatalf("statusFile -> StatusPagesConfig.status member call not resolved")
	}
	// Chained receiver `call.application.resolveResource(...)`: the property
	// hop is typed by the cross-file interface property field symbol.
	if got := resolveResourceTarget("bestCompressionFit"); got != "Application" {
		t.Fatalf("bestCompressionFit chained call resolved to receiver %q, want Application", got)
	}
	// Bare receiver `application` inside an ApplicationCall extension body is
	// this.application, typed by the same cross-file property.
	if got := resolveResourceTarget("respondStaticResource"); got != "Application" {
		t.Fatalf("respondStaticResource property-receiver call resolved to receiver %q, want Application", got)
	}
}

// Kotlin `fun interface`, modifier-prefixed interface declarations, and
// interface-body properties must all survive into the symbol inventory
// (evidence: ktor's HttpClientEngine/HttpClientPlugin and okhttp's Interceptor
// were absent or misclassified in the snapshots).
func TestKotlinInterfaceDeclarationKinds(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "client/HttpClientEngine.kt", `package client

public interface HttpClientEngine : CoroutineScope, Closeable {
    public val dispatcher: CoroutineDispatcher

    @InternalAPI
    public suspend fun execute(data: HttpRequestData): HttpResponseData
}

@OptIn(InternalAPI::class)
public sealed interface Marker {
}
`)
	writeFile(t, repo, "client/Interceptor.kt", `package client

fun interface Interceptor {
  fun intercept(chain: Chain): Response

  interface Chain {
    fun proceed(request: Request): Response
  }
}
`)

	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	kinds := map[string]string{}
	for _, s := range snapshot.Symbols {
		kinds[s.QualifiedName] = s.Kind
	}
	for _, name := range []string{"HttpClientEngine", "Marker", "Interceptor", "Interceptor.Chain"} {
		if kinds[name] != "interface" {
			t.Fatalf("kind of %s = %q, want interface (all symbols: %v)", name, kinds[name], kinds)
		}
	}
	for _, name := range []string{"Interceptor.intercept", "Interceptor.Chain.proceed"} {
		if kinds[name] != "method" {
			t.Fatalf("kind of %s = %q, want method", name, kinds[name])
		}
	}
	// Interface-body properties become field symbols with their declared type.
	found := false
	for _, s := range snapshot.Symbols {
		if s.QualifiedName == "HttpClientEngine.dispatcher" && s.Kind == "field" && strings.Contains(s.Signature, "CoroutineDispatcher") {
			found = true
		}
	}
	if !found {
		t.Fatalf("interface-body property HttpClientEngine.dispatcher not extracted as a typed field")
	}
}
