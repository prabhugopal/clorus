//! TCP sockets, as Java's `ServerSocket` and `Socket`: host objects over
//! Rust's `std::net`, with the functions clorus.net is written on.
//!
//! A socket can be closed while another thread is blocked on it (a server
//! stopped while its accept loop waits, a connection closed while a read
//! waits), so the OS object is shared: every operation holds its own
//! reference for as long as it runs, and closing only marks the socket
//! closed, wakes what is blocked on it and drops the socket's reference.
//! The OS socket is closed, and a listener's port freed, once the last
//! operation using it returns. Failures raise Java's exceptions, with the
//! OS's message: BindException, ConnectException, SocketException.

use crate::error;
use crate::host::{host_value, int_arg, string_arg, HostObject};
use crate::value::Value;
use std::any::Any;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

/// A listening socket, as Java's ServerSocket.
pub struct ServerSocket {
    listener: Mutex<Option<Arc<TcpListener>>>,
    addr: SocketAddr,
}

/// A connected socket, as Java's Socket.
pub struct Socket {
    stream: Mutex<Option<Arc<TcpStream>>>,
    peer: Option<SocketAddr>,
}

fn closed() -> *mut Value {
    error::raise_class("SocketException", "Socket closed")
}

fn io_error(class: &str, e: std::io::Error) -> *mut Value {
    error::raise_class(class, &e.to_string())
}

impl ServerSocket {
    fn listener(&self) -> Option<Arc<TcpListener>> {
        self.listener.lock().unwrap().clone()
    }

    /// A connection accepted, waiting for one; SocketException once closed.
    fn accept(&self) -> *mut Value {
        let Some(listener) = self.listener() else { return closed() };
        let accepted = listener.accept();
        // Closing wakes a blocked accept with a connection of its own.
        if self.listener().is_none() {
            return closed();
        }
        match accepted {
            Ok((stream, peer)) => socket_value(stream, Some(peer)),
            Err(e) => io_error("SocketException", e),
        }
    }

    fn close(&self) {
        if self.listener.lock().unwrap().take().is_some() {
            // Wake an accept blocked on it: it sees the socket closed.
            let mut wake = self.addr;
            if wake.ip().is_unspecified() {
                wake.set_ip(std::net::Ipv4Addr::LOCALHOST.into());
            }
            let _ = TcpStream::connect_timeout(&wake, std::time::Duration::from_millis(200));
        }
    }
}

impl Socket {
    fn stream(&self) -> Option<Arc<TcpStream>> {
        self.stream.lock().unwrap().clone()
    }

    /// Up to `max` bytes read, as text (UTF-8, lossily); nil at the end of
    /// the stream; SocketException once closed.
    fn read(&self, max: usize) -> *mut Value {
        let Some(stream) = self.stream() else { return closed() };
        let mut buf = vec![0u8; max.max(1)];
        match (&*stream).read(&mut buf) {
            Ok(0) => Value::nil(),
            Ok(n) => Value::string(&String::from_utf8_lossy(&buf[..n])),
            Err(_) if self.stream().is_none() => closed(),
            Err(e) => io_error("SocketException", e),
        }
    }

    /// Write all of `text`'s bytes.
    fn write(&self, text: &str) -> *mut Value {
        let Some(stream) = self.stream() else { return closed() };
        match (&*stream).write_all(text.as_bytes()).and_then(|_| (&*stream).flush()) {
            Ok(()) => Value::nil(),
            Err(e) => io_error("SocketException", e),
        }
    }

    fn close(&self) {
        if let Some(stream) = self.stream.lock().unwrap().take() {
            // Wake a read blocked on it.
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

impl Drop for ServerSocket {
    fn drop(&mut self) {
        self.close();
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.close();
    }
}

fn socket_value(stream: TcpStream, peer: Option<SocketAddr>) -> *mut Value {
    host_value(Socket { stream: Mutex::new(Some(Arc::new(stream))), peer })
}

fn boolean(b: bool) -> *mut Value {
    Value::boolean(b)
}

impl HostObject for ServerSocket {
    fn class(&self) -> &'static str {
        "ServerSocket"
    }

    unsafe fn method(&self, _this: *mut Value, name: &str, args: &[*mut Value]) -> Option<*mut Value> {
        Some(match (name, args) {
            ("accept", []) => self.accept(),
            ("close", []) => {
                self.close();
                Value::nil()
            }
            ("isClosed", []) => boolean(self.listener().is_none()),
            ("getLocalPort", []) => Value::long(self.addr.port() as i64),
            _ => return None,
        })
    }

    fn text(&self) -> Option<String> {
        Some(format!("ServerSocket[addr={},localport={}]", self.addr.ip(), self.addr.port()))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl HostObject for Socket {
    fn class(&self) -> &'static str {
        "Socket"
    }

    unsafe fn method(&self, _this: *mut Value, name: &str, args: &[*mut Value]) -> Option<*mut Value> {
        Some(match (name, args) {
            ("close", []) => {
                self.close();
                Value::nil()
            }
            ("isClosed", []) => boolean(self.stream().is_none()),
            ("getPort", []) => Value::long(self.peer.map_or(0, |p| p.port() as i64)),
            ("getLocalPort", []) => Value::long(
                self.stream().and_then(|s| s.local_addr().ok()).map_or(-1, |a| a.port() as i64),
            ),
            _ => return None,
        })
    }

    fn text(&self) -> Option<String> {
        Some(match self.peer {
            Some(peer) => format!("Socket[addr={},port={}]", peer.ip(), peer.port()),
            None => "Socket[unconnected]".to_string(),
        })
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

unsafe fn server_of<'a>(val: *mut Value) -> Result<&'a ServerSocket, *mut Value> {
    (unsafe { crate::host::downcast::<ServerSocket>(val) }).ok_or_else(|| error::cast(val, "ServerSocket"))
}

unsafe fn socket_of<'a>(val: *mut Value) -> Result<&'a Socket, *mut Value> {
    (unsafe { crate::host::downcast::<Socket>(val) }).ok_or_else(|| error::cast(val, "Socket"))
}

fn port_of(val: *mut Value) -> Result<u16, *mut Value> {
    match unsafe { int_arg(val) } {
        Some(port) if (0..=65535).contains(&port) => Ok(port as u16),
        Some(port) => Err(error::raise_class("IllegalArgumentException", &format!("Port value out of range: {port}"))),
        None => Err(error::cast(val, "Number")),
    }
}

/// `(listen host port)`: a server socket bound to port on host's address
/// (`"127.0.0.1"` for this machine alone, `"0.0.0.0"` for every
/// interface; port 0 for any free port).
///
/// # Safety
///
/// `host` and `port` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_tcp_listen(host: *mut Value, port: *mut Value) -> *mut Value {
    let Some(host_name) = (unsafe { string_arg(host) }) else {
        return error::cast(host, "String");
    };
    let port = match port_of(port) {
        Ok(port) => port,
        Err(e) => return e,
    };
    match TcpListener::bind((host_name, port)).and_then(|l| Ok((l.local_addr()?, l))) {
        Ok((addr, listener)) => host_value(ServerSocket { listener: Mutex::new(Some(Arc::new(listener))), addr }),
        Err(e) => io_error("BindException", e),
    }
}

/// `(connect host port)`: a socket connected to host's port.
///
/// # Safety
///
/// `host` and `port` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_tcp_connect(host: *mut Value, port: *mut Value) -> *mut Value {
    let Some(host_name) = (unsafe { string_arg(host) }) else {
        return error::cast(host, "String");
    };
    let port = match port_of(port) {
        Ok(port) => port,
        Err(e) => return e,
    };
    match TcpStream::connect((host_name, port)) {
        Ok(stream) => {
            let peer = stream.peer_addr().ok();
            socket_value(stream, peer)
        }
        Err(e) => io_error("ConnectException", e),
    }
}

/// `(accept server)`: a connection, waiting for one.
///
/// # Safety
///
/// `server` is a live value, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_tcp_accept(server: *mut Value) -> *mut Value {
    match unsafe { server_of(server) } {
        Ok(server) => server.accept(),
        Err(e) => e,
    }
}

/// `(read socket max-bytes)`: up to max-bytes read, as text; nil at the end.
///
/// # Safety
///
/// `socket` and `max_bytes` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_tcp_read(socket: *mut Value, max_bytes: *mut Value) -> *mut Value {
    let socket = match unsafe { socket_of(socket) } {
        Ok(socket) => socket,
        Err(e) => return e,
    };
    match unsafe { int_arg(max_bytes) } {
        Some(n) if n > 0 => socket.read(n as usize),
        Some(n) => error::raise_class("IllegalArgumentException", &format!("max-bytes must be positive: {n}")),
        None => error::cast(max_bytes, "Number"),
    }
}

/// `(write socket text)`: write all of text, UTF-8.
///
/// # Safety
///
/// `socket` and `text` are live values, borrowed: see the [calling
/// convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_tcp_write(socket: *mut Value, text: *mut Value) -> *mut Value {
    let socket = match unsafe { socket_of(socket) } {
        Ok(socket) => socket,
        Err(e) => return e,
    };
    match unsafe { string_arg(text) } {
        Some(text) => socket.write(text),
        None => error::cast(text, "String"),
    }
}

/// `(close s)`: close a socket or server socket; closing again does nothing.
///
/// # Safety
///
/// `s` is a live value, borrowed: see the [calling convention](crate#calling-convention).
#[no_mangle]
pub unsafe extern "C" fn clorus_tcp_close(s: *mut Value) -> *mut Value {
    unsafe {
        if let Some(server) = crate::host::downcast::<ServerSocket>(s) {
            server.close();
        } else if let Some(socket) = crate::host::downcast::<Socket>(s) {
            socket.close();
        } else {
            return error::cast(s, "Socket");
        }
    }
    Value::nil()
}
