package main

import (
	"encoding/binary"
	"io"
	"net"
	"net/http"
	"strconv"
	"testing"
	"time"

	"github.com/gorilla/websocket"
)

func TestParseTorProxy(t *testing.T) {
	for value, want := range map[string]string{
		"1":                       "socks5://127.0.0.1:9050",
		"on":                      "socks5://127.0.0.1:9050",
		"127.0.0.1:9150":          "socks5://127.0.0.1:9150",
		"socks5h://10.0.0.2:9050": "socks5://10.0.0.2:9050",
	} {
		got, err := parseTorProxy(value)
		if err != nil || got.String() != want {
			t.Errorf("parseTorProxy(%q) = %v, %v; want %s", value, got, err, want)
		}
	}

	for _, off := range []string{"", "0", "off"} {
		if got, err := parseTorProxy(off); got != nil || err != nil {
			t.Errorf("parseTorProxy(%q) = %v, %v; want off", off, got, err)
		}
	}

	if _, err := parseTorProxy("9050"); err == nil {
		t.Error("a port alone should be refused")
	}
}

// socksServer accepts one SOCKS5 connection, records the address asked
// for and refuses it (nothing needs to connect).
func socksServer(t *testing.T) (string, <-chan string) {
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { listener.Close() })

	asked := make(chan string, 1)

	go func() {
		conn, err := listener.Accept()
		if err != nil {
			return
		}
		defer conn.Close()
		conn.SetDeadline(time.Now().Add(5 * time.Second))

		head := make([]byte, 2)
		io.ReadFull(conn, head)
		io.ReadFull(conn, make([]byte, head[1]))
		conn.Write([]byte{5, 0})

		request := make([]byte, 4)
		io.ReadFull(conn, request)

		var host string
		switch request[3] {
		case 3: // a name: the proxy resolves it
			size := make([]byte, 1)
			io.ReadFull(conn, size)
			name := make([]byte, size[0])
			io.ReadFull(conn, name)
			host = "name:" + string(name)
		case 1:
			ip := make([]byte, 4)
			io.ReadFull(conn, ip)
			host = "ip:" + net.IP(ip).String()
		}

		port := make([]byte, 2)
		io.ReadFull(conn, port)
		asked <- host + ":" + strconv.Itoa(int(binary.BigEndian.Uint16(port)))
		conn.Write([]byte{5, 5, 0, 1, 0, 0, 0, 0, 0, 0})
	}()

	return listener.Addr().String(), asked
}

func withTor(t *testing.T, address string) {
	proxy, err := parseTorProxy(address)
	if err != nil {
		t.Fatal(err)
	}

	saved := torProxy
	torProxy = proxy
	t.Cleanup(func() { torProxy = saved })
}

func TestTorModeSendsNamesToTheProxy(t *testing.T) {
	address, asked := socksServer(t)
	withTor(t, address)
	t.Setenv("HTTPS_PROXY", "http://127.0.0.1:1")

	client := http.Client{Timeout: 5 * time.Second, Transport: newTransport()}
	if _, err := client.Get("http://exampleexampleexample.onion/api/health"); err == nil {
		t.Fatal("the test proxy refuses every connection")
	}

	if got := <-asked; got != "name:exampleexampleexample.onion:80" {
		t.Errorf("asked the proxy for %q", got)
	}
}

func TestTorModeWebsocketGoesThroughTheProxy(t *testing.T) {
	address, asked := socksServer(t)
	withTor(t, address)

	dialer := websocket.Dialer{Proxy: networkProxy, HandshakeTimeout: 5 * time.Second}
	if _, _, err := dialer.Dial("ws://exampleexampleexample.onion/ws", nil); err == nil {
		t.Fatal("the test proxy refuses every connection")
	}

	if got := <-asked; got != "name:exampleexampleexample.onion:80" {
		t.Errorf("asked the proxy for %q", got)
	}
}
