# clorus.http

A small HTTP/1.1 server with Ring's contract: a handler is a function
of a request map to a response map.

## `max-request-bytes`

*Var*

<pre class="docstring">The most bytes of a request (headers and body) a server reads.</pre>

## `parse-http-request`

*Function*

```clojure
(parse-http-request raw)
```

<pre class="docstring">The Ring request map of raw, a whole HTTP/1.1 request.</pre>

## `render-http-response`

*Function*

```clojure
(render-http-response {:keys [status headers body], :or {status 200, headers {}, body ""}})
```

<pre class="docstring">The HTTP/1.1 text of a Ring response map.</pre>

## `start-server`

*Function*

```clojure
(start-server port handler)
(start-server port handler opts)
```

<pre class="docstring">Start an HTTP server on port, calling handler (a function of a Ring
request map to a response map) for every request, each connection on a
thread of its own. Returns the server, for stop-server.

It listens on this machine's loopback address alone (127.0.0.1): only
programs on the same machine reach it. Options: :host, the address to
listen on instead ("0.0.0.0" for every interface, reachable from the
network).</pre>

## `stop-server`

*Function*

```clojure
(stop-server server)
```

<pre class="docstring">Stop a server started with start-server: it accepts no more
connections; those it accepted are still served.</pre>

