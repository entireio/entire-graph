package sem

import (
	"fmt"
	"testing"
)

func TestGoRouteWrappedMountDoesNotInventBareRoute(t *testing.T) {
	for _, target := range []string{"api.With(auth)", "wrap(api)", "api"} {
		t.Run(target, func(t *testing.T) {
			source := fmt.Sprintf(`package p
import "github.com/go-chi/chi/v5"
func routes() {
 r := chi.NewRouter()
 api := chi.NewRouter()
 api.Get("/users", users)
 r.Mount("/v1", %s)
 r.Get("/health", health)
}`, target)

			repo := t.TempDir()
			writeFile(t, repo, "routes.go", source+"\nfunc users() {}\nfunc health() {}\n")
			snapshot, err := BuildProviderSnapshot(t.Context(), repo, "mount-review")
			if err != nil {
				t.Fatal(err)
			}
			routes := map[string]int{}
			for _, relation := range snapshot.Relations {
				if relation.Type == "HANDLES_ROUTE" {
					routes[relation.ToID]++
				}
			}
			if routes[expectedExternalID("route", "/users")] != 0 || routes[expectedExternalID("route", "/health")] != 1 {
				t.Fatalf("snapshot invented a route or lost root control: %v", routes)
			}
			wantMounted := 0
			if target == "api" {
				wantMounted = 1
			}
			if routes[expectedExternalID("route", "/v1/users")] != wantMounted {
				t.Fatalf("snapshot mount evidence: %v", routes)
			}

		})
	}
}
