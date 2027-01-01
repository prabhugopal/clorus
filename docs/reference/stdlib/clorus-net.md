# clorus.net

TCP sockets: a server socket to accept connections on, and connected
sockets to read and write text on.

## `accept`

*Function*

```clojure
(accept server)
```

<pre class="docstring">A socket connected to the next client of server, waiting for one.
Throws SocketException once server is closed, which wakes an accept
waiting on it.</pre>

## `close`

*Function*

```clojure
(close socket)
```

<pre class="docstring">Close socket, or a server socket; closing again does nothing. Wakes a
read or accept waiting on it.</pre>

## `connect`

*Function*

```clojure
(connect host port)
```

<pre class="docstring">A socket connected to port on host.</pre>

## `listen`

*Function*

```clojure
(listen port)
(listen host port)
```

<pre class="docstring">A server socket listening on port: on this machine's loopback address
alone (127.0.0.1) unless host names the address to listen on
("0.0.0.0" for every interface). Port 0 takes any free port
((.getLocalPort server) gives it).</pre>

## `read`

*Function*

```clojure
(read socket)
(read socket max-bytes)
```

<pre class="docstring">Up to max-bytes (4096 by default) read from socket, as text (UTF-8),
waiting for some; nil at the end of the stream.</pre>

## `read-all`

*Function*

```clojure
(read-all socket)
```

<pre class="docstring">Everything read from socket until the end of the stream, as text.</pre>

## `write`

*Function*

```clojure
(write socket text)
```

<pre class="docstring">Write text to socket, all of it, UTF-8.</pre>

