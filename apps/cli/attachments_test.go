package main

import (
	"bytes"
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

			got, err := fetchSealed("token", id)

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

	if _, err := fetchSealed("token", id); err == nil || asked != 1 {
		t.Fatalf("err %v, asked %d times", err, asked)
	}
}
