package sem

import "testing"

func TestGroovyExtensionRouting(t *testing.T) {
	for _, path := range []string{"build.gradle", "Script.groovy", "helper.gvy"} {
		entities, language, status := fixtureParser{}.ParseWithStatus(path, "def helper() { }\n")
		if language != "Groovy" {
			t.Fatalf("%s language = %q, want Groovy", path, language)
		}
		if status.ParseError {
			t.Fatalf("%s parse status: %#v", path, status)
		}
		if len(entities) != 1 || entities[0].Name != "helper" || entities[0].Kind != "function" {
			t.Fatalf("%s entities = %#v", path, entities)
		}
	}
}
