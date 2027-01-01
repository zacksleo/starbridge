// Package main exposes a small synchronous interface to tsnet for the Rust supervisor.
// Calls run on blocking workers, never on the ArkWeb thread.
package main

// #include <stdlib.h>
import "C"

import (
	"context"
	"encoding/json"
	"errors"
	"net"
	"net/netip"
	"os"
	"path/filepath"
	"sync"
	"time"
	"unsafe"

	"tailscale.com/envknob"
	"tailscale.com/ipn"
	"tailscale.com/net/netmon"
	"tailscale.com/net/netns"
	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
)

type request struct {
	Op, Dir, Name, Control, Key, IP string
}

var (
	mu     sync.RWMutex
	server *tsnet.Server
	dir    string
)

// The app sandbox denies NETLINK_ROUTE. Let the kernel choose a local
// address on each poll. Connecting a UDP socket sends no packets.
func interfaces() ([]netmon.Interface, error) {
	var addrs []net.Addr
	for _, dest := range []string{"192.0.2.1:80", "[2001:db8::1]:80"} {
		conn, err := net.Dial("udp", dest)
		if err != nil {
			continue
		}
		local := conn.LocalAddr().(*net.UDPAddr)
		conn.Close()
		bits := 128
		if local.IP.To4() != nil {
			bits = 32
		}
		addrs = append(addrs, &net.IPNet{IP: local.IP, Mask: net.CIDRMask(bits, bits)})
	}
	if len(addrs) == 0 {
		return nil, nil
	}
	return []netmon.Interface{{Interface: &net.Interface{Index: 1, Name: "default", Flags: net.FlagUp | net.FlagRunning}, AltAddrs: addrs}}, nil
}

func init() {
	netmon.RegisterInterfaceGetter(interfaces)
	// There is no TUN or alternate routing namespace in the HAP.
	// Binding a socket to a Linux interface can select loopback in this sandbox.
	netns.SetEnabled(false)
}

func quiet(string, ...any) {}

func start(name, control, key string) error {
	if server != nil {
		server.Close()
		server = nil
	}
	envknob.SetNoLogsNoSupport()
	os.Setenv("SSL_CERT_DIR", "/system/etc/security/certificates")
	s := &tsnet.Server{Dir: dir, Hostname: name, ControlURL: control, AuthKey: key, UserLogf: quiet, Logf: quiet}
	if err := s.Start(); err != nil {
		return err
	}
	server = s
	if key != "" {
		// NeedsLogin is transient during registration. Wait before allowing
		// the watchdog to request another single-use key.
		ctx, cancel := context.WithTimeout(context.Background(), 25*time.Second)
		defer cancel()
		_, err := s.Up(ctx)
		return err
	}
	return nil
}

func dispatch(r request) (any, error) {
	switch r.Op {
	case "init", "up", "stop", "logout", "proxy":
		mu.Lock()
		defer mu.Unlock()
	default:
		mu.RLock()
		defer mu.RUnlock()
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	switch r.Op {
	case "init":
		if server != nil {
			return nil, nil
		}
		dir = r.Dir
		data, err := os.ReadFile(filepath.Join(dir, "control.url"))
		if os.IsNotExist(err) {
			return nil, nil
		}
		if err != nil {
			return nil, err
		}
		if len(data) == 0 {
			return nil, errors.New("missing control URL")
		}
		return nil, start(r.Name, string(data), "")
	case "up":
		if dir == "" || r.Key == "" || r.Control == "" {
			return nil, errors.New("missing bootstrap data")
		}
		if err := os.WriteFile(filepath.Join(dir, "control.url"), []byte(r.Control), 0600); err != nil {
			return nil, err
		}
		return nil, start(r.Name, r.Control, r.Key)
	case "stop":
		if server != nil {
			err := server.Close()
			server = nil
			return nil, err
		}
		return nil, nil
	}
	if server == nil {
		if r.Op == "status" {
			return map[string]string{"BackendState": "NeedsLogin"}, nil
		}
		return nil, errors.New("tsnet is offline")
	}
	client, err := server.LocalClient()
	if err != nil {
		return nil, err
	}
	switch r.Op {
	case "status":
		return client.Status(ctx)
	case "logout":
		return nil, client.Logout(ctx)
	case "hostname":
		_, err := client.EditPrefs(ctx, &ipn.MaskedPrefs{Prefs: ipn.Prefs{Hostname: r.Name}, HostnameSet: true})
		return nil, err
	case "proxy":
		addr, token, _, err := server.Loopback()
		return []string{addr, token}, err
	case "ping":
		ip, err := netip.ParseAddr(r.IP)
		if err != nil {
			return nil, err
		}
		ctx, cancel := context.WithTimeout(ctx, 2*time.Second)
		defer cancel()
		result, err := client.Ping(ctx, ip, tailcfg.PingDisco)
		if err != nil {
			return nil, err
		}
		if result.Err != "" {
			return nil, errors.New(result.Err)
		}
		return result, nil
	default:
		return nil, errors.New("unknown tsnet operation")
	}
}

//export SBNetwork
func SBNetwork(input *C.char) (out *C.char) {
	defer func() {
		if recover() != nil {
			out = C.CString(`{"error":"tsnet internal error"}`)
		}
	}()
	var r request
	if json.Unmarshal([]byte(C.GoString(input)), &r) != nil {
		return C.CString(`{"error":"invalid request"}`)
	}
	value, err := dispatch(r)
	if err != nil {
		value = map[string]string{"error": err.Error()}
	}
	data, err := json.Marshal(value)
	if err != nil {
		return C.CString(`{"error":"invalid response"}`)
	}
	return C.CString(string(data))
}

//export SBFree
func SBFree(ptr *C.char) { C.free(unsafe.Pointer(ptr)) }

func main() {}
