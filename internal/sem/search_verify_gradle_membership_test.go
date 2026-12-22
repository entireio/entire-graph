package sem

import "testing"

func TestSearchVerifyGradleNestedWrapperPreservesProjectOwnership(t *testing.T) {
	const source = "lib/src/main/java/A.java"
	const test = "lib/src/test/java/ATest.java"
	const deepSource = "modules/lib/src/main/java/A.java"
	const deepTest = "modules/lib/src/test/java/ATest.java"
	runSearchVerifyGradleBoundaryCases(t, []searchVerifyGradleBoundaryCase{
		{
			name: "the nearest wrapper runs the declared project from its settings root",
			files: map[string]string{
				"gradlew": "", "settings.gradle": "include ':lib'\n",
				"lib/gradlew": "", "lib/build.gradle": "",
			},
			sourcePath: source, testPath: test,
			wantNarrow: "cd lib && ./gradlew -p .. :lib:test --tests 'ATest'",
			wantSuite:  "cd lib && ./gradlew -p .. :lib:test",
		},
		{
			name: "settings two levels above the only wrapper",
			files: map[string]string{
				"settings.gradle.kts": "include(\":modules:lib\")\n",
				"modules/lib/gradlew": "", "modules/lib/build.gradle.kts": "",
			},
			sourcePath: deepSource, testPath: deepTest,
			wantNarrow: "cd modules/lib && ./gradlew -p ../.. :modules:lib:test --tests 'ATest'",
			wantSuite:  "cd modules/lib && ./gradlew -p ../.. :modules:lib:test",
		},
		{
			name: "wrapper between project and settings",
			files: map[string]string{
				"settings.gradle": "include ':modules:lib'\n",
				"modules/gradlew": "", "modules/lib/build.gradle": "",
			},
			sourcePath: deepSource, testPath: deepTest,
			wantNarrow: "cd modules && ./gradlew -p .. :modules:lib:test --tests 'ATest'",
			wantSuite:  "cd modules && ./gradlew -p .. :modules:lib:test",
		},
		{
			name: "a nested wrapper cannot claim an undeclared project",
			files: map[string]string{
				"gradlew": "", "settings.gradle": "include ':app'\n", "build.gradle": "",
				"lib/gradlew": "", "lib/build.gradle": "",
			},
			sourcePath: source, testPath: test,
		},
		{
			name: "a nested wrapper cannot claim a remapped project",
			files: map[string]string{
				"settings.gradle": "include ':lib'\nproject(':lib').projectDir = file('other')\n",
				"lib/gradlew":     "", "lib/build.gradle": "",
			},
			sourcePath: source, testPath: test,
		},
		{
			name: "an independent build has its own settings",
			files: map[string]string{
				"gradlew": "", "settings.gradle": "include ':app'\n",
				"lib/gradlew": "", "lib/build.gradle": "", "lib/settings.gradle": "",
			},
			sourcePath: source, testPath: test,
			wantNarrow: "cd lib && ./gradlew :test --tests 'ATest'",
			wantSuite:  "cd lib && ./gradlew test",
		},
		{
			name:       "a standalone wrapper without settings",
			files:      map[string]string{"lib/gradlew": "", "lib/build.gradle": ""},
			sourcePath: source, testPath: test,
			wantNarrow: "cd lib && ./gradlew :test --tests 'ATest'",
			wantSuite:  "cd lib && ./gradlew test",
		},
		{
			name:       "a quoted wrapper directory",
			files:      map[string]string{"my build/gradlew": "", "my build/build.gradle": ""},
			sourcePath: "my build/src/main/java/A.java", testPath: "my build/src/test/java/ATest.java",
			wantNarrow: "cd 'my build' && ./gradlew :test --tests 'ATest'",
			wantSuite:  "cd 'my build' && ./gradlew test",
		},
	})
}

func TestSearchVerifyGradleNestedWrapperNeedsCompleteSettingsWalk(t *testing.T) {
	evidence := searchVerifyTestEvidence(map[string]string{
		"lib/gradlew": "", "lib/build.gradle": "", "settings.gradle": "include ':other'\n",
	})
	// The wrapper and manifest are visible, but no budget remains to prove
	// that this is a standalone build.
	evidence.reads = searchVerifyMaxReads - 2
	if _, ok := searchVerifyGradleTargetForDir("lib", "lib/A.java", "", &evidence); ok {
		t.Fatal("an incomplete settings walk cannot establish a standalone build")
	}
}

func TestBuildSearchVerifyGradleUndeclaredProjectFallback(t *testing.T) {
	files := map[string]string{
		"gradlew": "", "settings.gradle": "include ':app'\n", "build.gradle": "",
		"lib/gradlew": "", "lib/build.gradle": "",
		"lib/src/main/java/A.java": "", "lib/src/test/java/ATest.java": "",
	}
	got := buildSearchVerifyCommand([]SearchResult{
		{Rank: 1, FilePath: "lib/src/main/java/A.java", Section: searchSectionPrimary},
		{Rank: 2, FilePath: "lib/src/test/java/ATest.java", Section: searchSectionCoveringTest},
	}, searchVerifyTestEvidence(files))
	if got == nil || got.Tier != searchVerifyTierNone ||
		got.Command != "none derivable (no safe verification command found) - syntax-check the file you edited and stop." ||
		got.DerivedFrom != "repository evidence did not establish a safe verification command" {
		t.Fatalf("expected an explicit decline despite the manifest, got %+v", got)
	}
}
