package dostoevsky

import (
	"encoding/json"
	"os"
	"testing"
)

func TestStampVectors(t *testing.T) {
	data, err := os.ReadFile("contracts/v1/stamp/vectors.json")
	if err != nil {
		t.Fatal(err)
	}
	var v struct {
		Good []struct {
			Format                 uint32
			Engine, Version, Bytes string
		}
		Bad []struct{ Name, Bytes string }
	}
	if err := json.Unmarshal(data, &v); err != nil {
		t.Fatal(err)
	}
	if len(v.Good) == 0 || len(v.Bad) == 0 {
		t.Fatal("no vectors")
	}
	for _, c := range v.Good {
		want := stamp{c.Format, c.Engine, c.Version}
		got, err := parseStamp([]byte(c.Bytes))
		if err != nil || got != want {
			t.Errorf("%q: %v, %v", c.Bytes, got, err)
		}
		if s := string(want.encode()); s != c.Bytes {
			t.Errorf("wrote %q for %q", s, c.Bytes)
		}
	}
	for _, c := range v.Bad {
		if got, err := parseStamp([]byte(c.Bytes)); err == nil {
			t.Errorf("%s: read as %v", c.Name, got)
		}
	}
}
