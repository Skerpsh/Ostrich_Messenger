package main

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"
)

// A file is downloaded through its short-lived link, without the session;
// a server without links, or a link that fails, falls back to the session.
func TestFetchSealed(t *testing.T) {
	const id = "6f2b4ad0-8a3e-4c51-9d7b-1e2f3a4b5c6d"
	file := []byte("sealed bytes")

	cases := []struct {
		name string
		// The answer to the link request, and to the link itself.
		link, blob int
		// Which way the file came.
		want string
	}{
		{"link", http.StatusOK, http.StatusOK, "link"},
		{"older server", http.StatusNotFound, 0, "session"},
		{"link fails", http.StatusOK, http.StatusForbidden, "session"},
	}

	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			var came string

			server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				switch r.URL.Path {
				case "/api/attachments/" + id + "/link":
					w.WriteHeader(c.link)

					if c.link == http.StatusOK {
						w.Write([]byte(`{"url":"/api/blobs/` + id + `?e=1&s=x"}`))
					} else {
						w.Write([]byte(`{"error":"Not Found"}`))
					}
				case "/api/blobs/" + id:
					if r.Header.Get("Authorization") != "" {
						t.Error("the link was sent with the session")
					}

					w.WriteHeader(c.blob)

					if c.blob == http.StatusOK {
						came = "link"
						w.Write(file)
					}
				case "/api/attachments/" + id:
					if r.Header.Get("Authorization") != "Bearer token" {
						t.Error("no session")
					}

					came = "session"
					w.Write(file)
				default:
					http.NotFound(w, r)
				}
			}))
			defer server.Close()

			saved := serverURL
			serverURL = server.URL
			defer func() { serverURL = saved }()

			got, err := fetchSealed("token", attachment{ID: id})

			if err != nil || !bytes.Equal(got, file) || came != c.want {
				t.Fatalf("got %q, %v, by %q", got, err, came)
			}
		})
	}
}

// A file the user may not read is not tried again with the session.
func TestFetchSealedNotFound(t *testing.T) {
	const id = "6f2b4ad0-8a3e-4c51-9d7b-1e2f3a4b5c6d"
	asked := 0

	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		asked++
		w.WriteHeader(http.StatusNotFound)
		w.Write([]byte(`{"error":"Attachment not found"}`))
	}))
	defer server.Close()

	saved := serverURL
	serverURL = server.URL
	defer func() { serverURL = saved }()

	if _, err := fetchSealed("token", attachment{ID: id}); err == nil || asked != 1 {
		t.Fatalf("err %v, asked %d times", err, asked)
	}
}

// A file comes from the first nest that serves the one the message names;
// nests that fail are reported, and with "Use only the main server" no
// nest is asked.
func TestFetchSealedFromMirrors(t *testing.T) {
	const id = "6f2b4ad0-8a3e-4c51-9d7b-1e2f3a4b5c6d"
	file := []byte("sealed bytes")
	hash := attachmentHash(file)

	var asked []string
	nests := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		asked = append(asked, r.URL.Path)

		if r.Header.Get("Authorization") != "" {
			t.Error("a nest got the session")
		}

		switch r.URL.Path {
		case "/broken/b/" + hash:
			w.WriteHeader(http.StatusInternalServerError)
		case "/other/b/" + hash:
			w.Write([]byte("another file"))
		case "/good/b/" + hash:
			w.Write(file)
		}
	}))
	defer nests.Close()

	saved := mirrorClient
	mirrorClient = nests.Client()
	defer func() { mirrorClient = saved }()

	reports := make(chan string, 4)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/api/attachments/" + id + "/link":
			mirrors := []mirror{
				{Nest: "n1", URL: nests.URL + "/broken/b/" + hash},
				{Nest: "n2", URL: nests.URL + "/other/b/" + hash},
				{Nest: "n3", URL: nests.URL + "/good/b/" + hash},
			}
			json.NewEncoder(w).Encode(map[string]any{"url": "/api/blobs/" + id + "?e=1&s=x", "mirrors": mirrors})
		case "/api/nests/n1/report", "/api/nests/n2/report":
			var body map[string]string
			json.NewDecoder(r.Body).Decode(&body)
			reports <- r.URL.Path + " " + body["reason"]
			w.WriteHeader(http.StatusNoContent)
		case "/api/blobs/" + id, "/api/attachments/" + id:
			w.Write(file)
		default:
			http.NotFound(w, r)
		}
	}))
	defer server.Close()

	savedURL := serverURL
	serverURL = server.URL
	defer func() { serverURL = savedURL }()

	got, err := fetchSealed("token", attachment{ID: id, Hash: hash, Size: int64(len(file))})

	if err != nil || !bytes.Equal(got, file) || len(asked) != 3 || !nestsSeen.Load() {
		t.Fatalf("got %q, %v, asked %v", got, err, asked)
	}

	want := map[string]bool{"/api/nests/n1/report error": true, "/api/nests/n2/report hash": true}

	for range 2 {
		if r := <-reports; !want[r] {
			t.Errorf("unexpected report %q", r)
		}
	}

	asked = nil
	mainServerOnly.Store(true)
	defer mainServerOnly.Store(false)

	if got, err := fetchSealed("token", attachment{ID: id, Hash: hash}); err != nil || !bytes.Equal(got, file) || len(asked) != 0 {
		t.Fatalf("main server only: got %q, %v, asked nests %v", got, err, asked)
	}
}
