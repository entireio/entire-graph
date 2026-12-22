package sem

import (
	"reflect"
	"testing"
)

// An element symbol comes only from a literal id attribute. Attributes whose
// name merely ends in "id" (data-id, :task-id, aria-style ids) and Vue
// bindings (:id, v-bind:id) used to mint elements named after their values.
func TestHTMLEntitiesOnlyLiteralIDAttributes(t *testing.T) {
	content := `<template>
  <div id="board-root" :task-id="selectedTaskId" data-id="card">
    <input :id="inputId" v-bind:id="rowDomId" data-testid="ticket-row">
    <span
id="first-on-line" :data-column-id="column.id"></span>
  </div>
</template>
`
	var got []string
	for _, entity := range htmlEntities("BoardColumn.vue", content, nil) {
		if entity.Kind == "element" {
			got = append(got, entity.Name)
		}
	}
	want := []string{"board-root", "first-on-line"}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("element symbols = %v, want %v", got, want)
	}
}
