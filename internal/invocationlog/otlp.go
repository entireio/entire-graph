package invocationlog

import (
	"encoding/json"
	"strconv"
	"unicode/utf8"
)

// One OTLP Logs ExportLogsServiceRequest per line. The single-element arrays
// keep each event independently readable and acknowledged. Only the subset
// we emit is needed here. No SDK, exporter or global telemetry initialization.
type exportLogs struct {
	ResourceLogs [1]resourceLogs `json:"resourceLogs"`
}

type resourceLogs struct {
	Resource  resource     `json:"resource"`
	ScopeLogs [1]scopeLogs `json:"scopeLogs"`
}

type resource struct {
	Attributes []attribute `json:"attributes"`
}

type scopeLogs struct {
	Scope      scope        `json:"scope"`
	LogRecords [1]logRecord `json:"logRecords"`
}

type scope struct {
	Name string `json:"name"`
}

type logRecord struct {
	Timestamp  int64       `json:"timeUnixNano,string"`
	Name       string      `json:"eventName"`
	Attributes []attribute `json:"attributes"`
	Body       *anyValue   `json:"body,omitempty"`
}

type attribute struct {
	Key   string   `json:"key"`
	Value anyValue `json:"value"`
}

// OTLP AnyValue is a oneof. Preserve empty strings and byte slices in argv.
// OTLP JSON represents 64-bit integers as decimal strings.
type anyValue struct {
	String  *string     `json:"stringValue,omitempty"`
	Integer string      `json:"intValue,omitempty"`
	Bytes   *[]byte     `json:"bytesValue,omitempty"`
	Array   *arrayValue `json:"arrayValue,omitempty"`
}

type arrayValue struct {
	Values []anyValue `json:"values"`
}

func stringAttr(key, value string) attribute {
	return attribute{key, anyValue{String: &value}}
}

func marshalOTLP(e event) ([]byte, error) {
	var req exportLogs
	r := &req.ResourceLogs[0]
	r.Resource.Attributes = []attribute{stringAttr("service.name", "entire-graph")}
	s := &r.ScopeLogs[0]
	s.Scope.Name = "entire.graph.invocation"
	l := &s.LogRecords[0]
	l.Timestamp = e.Time.UnixNano()
	l.Name = "graph." + e.Kind
	attrs := make([]attribute, 0, 4)
	attrs = append(attrs, stringAttr("invocation_id", e.ID), attribute{"seq", anyValue{Integer: strconv.FormatUint(e.Seq, 10)}})
	if e.Kind == "request" {
		args := make([]anyValue, len(e.Args))
		for i := range e.Args {
			args[i].String = &e.Args[i]
		}
		attrs = append(attrs, attribute{"argv", anyValue{Array: &arrayValue{args}}})
		if e.RawArgs != nil {
			raw := make([]anyValue, len(e.RawArgs))
			for i := range e.RawArgs {
				raw[i].Bytes = &e.RawArgs[i]
			}
			attrs = append(attrs, attribute{"argv_base64", anyValue{Array: &arrayValue{raw}}})
		}
		for _, kv := range [][2]string{{"agent", e.Agent}, {"session_id", e.Session}, {"thread_id", e.Thread}, {"version", e.Version}, {"repo", e.Repo}} {
			key, value := kv[0], kv[1]
			if value == "" {
				continue
			}
			if !utf8.ValidString(value) {
				// Keep the attribute name stable and use OTLP's byte representation.
				raw := []byte(value)
				attrs = append(attrs, attribute{key, anyValue{Bytes: &raw}})
				continue
			}
			attrs = append(attrs, stringAttr(key, value))
		}
	}
	if e.Exit != nil {
		attrs = append(attrs, attribute{"exit_code", anyValue{Integer: strconv.Itoa(*e.Exit)}}, attribute{"duration_ns", anyValue{Integer: strconv.FormatInt(e.Duration, 10)}})
	}
	l.Attributes = attrs
	if e.Binary != nil {
		l.Body = &anyValue{Bytes: &e.Binary}
	} else if e.Text != "" {
		l.Body = &anyValue{String: &e.Text}
	}
	return json.Marshal(&req)
}
