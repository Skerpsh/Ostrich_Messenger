package main

import (
	"fmt"
	"net"
	"net/http"
	"net/url"
	"os"
	"strings"
)

// Tor mode: OSTRICH_TOR=1 sends everything (the server, the websocket,
// files, the update check) through the Tor service on this computer
// (127.0.0.1:9050); OSTRICH_TOR=HOST:PORT names another SOCKS port, such
// as Tor Browser's 127.0.0.1:9150. The proxy also looks up the names, so
// nothing reaches the network around Tor; with Tor not running, nothing
// connects. With OSTRICH_SERVER set to the server's onion address the
// traffic never leaves Tor (docs/tor.md).
const defaultTorProxy = "127.0.0.1:9050"

var torProxy, torProxyErr = parseTorProxy(os.Getenv("OSTRICH_TOR"))

func parseTorProxy(value string) (*url.URL, error) {
	value = strings.TrimSpace(value)

	switch strings.ToLower(value) {
	case "", "0", "false", "off", "no":
		return nil, nil
	case "1", "true", "on", "yes":
		value = defaultTorProxy
	}

	value = strings.TrimPrefix(strings.TrimPrefix(value, "socks5h://"), "socks5://")

	host, port, err := net.SplitHostPort(value)
	if err != nil || host == "" || port == "" {
		return nil, fmt.Errorf("OSTRICH_TOR: want 1 or HOST:PORT of a Tor SOCKS port, got %q", value)
	}

	// Go's SOCKS5 client sends the name to the proxy, which resolves it.
	return &url.URL{Scheme: "socks5", Host: net.JoinHostPort(host, port)}, nil
}

// networkProxy is the proxy of every connection the CLI makes: Tor in Tor
// mode, whatever HTTPS_PROXY and the like say otherwise.
func networkProxy(request *http.Request) (*url.URL, error) {
	if torProxy != nil {
		return torProxy, nil
	}

	return http.ProxyFromEnvironment(request)
}

// transport is shared by every HTTP client, so none goes around Tor.
var transport = newTransport()

func newTransport() *http.Transport {
	t := http.DefaultTransport.(*http.Transport).Clone()
	t.Proxy = networkProxy
	return t
}
