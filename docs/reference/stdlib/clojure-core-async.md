# clojure.core.async

Channels, their buffers, go blocks that park instead of holding a
thread, and the functions over them, as core.async's.

## `->DroppingBuffer`

*Function*

```clojure
(->DroppingBuffer n)
```

<pre class="docstring">A new DroppingBuffer of the given field values, in the order its fields are declared.</pre>

## `->FixedBuffer`

*Function*

```clojure
(->FixedBuffer n)
```

<pre class="docstring">A new FixedBuffer of the given field values, in the order its fields are declared.</pre>

## `->MixImpl`

*Function*

```clojure
(->MixImpl out cs mode change)
```

<pre class="docstring">A new MixImpl of the given field values, in the order its fields are declared.</pre>

## `->MultImpl`

*Function*

```clojure
(->MultImpl ch taps)
```

<pre class="docstring">A new MultImpl of the given field values, in the order its fields are declared.</pre>

## `->PromiseBuffer`

*Function*

```clojure
(->PromiseBuffer)
```

<pre class="docstring">A new PromiseBuffer of the given field values, in the order its fields are declared.</pre>

## `->PubImpl`

*Function*

```clojure
(->PubImpl ch mults buf-fn)
```

<pre class="docstring">A new PubImpl of the given field values, in the order its fields are declared.</pre>

## `->SlidingBuffer`

*Function*

```clojure
(->SlidingBuffer n)
```

<pre class="docstring">A new SlidingBuffer of the given field values, in the order its fields are declared.</pre>

## `<!`

*Macro*

```clojure
(<! port)
```

<pre class="docstring">In a go block, a value taken from port, parking until there is one: nil
when it is closed.</pre>

## `<!!`

*Function*

```clojure
(<!! port)
```

<pre class="docstring">A value taken from port, waiting for one: nil when it is closed.</pre>

## `>!`

*Macro*

```clojure
(>! port val)
```

<pre class="docstring">In a go block, put val on port, parking until there is room: true, or
false when it is closed.</pre>

## `>!!`

*Function*

```clojure
(>!! port val)
```

<pre class="docstring">Put val on port, waiting for room: true, or false when it is closed.</pre>

## `DroppingBuffer`

*Var*

## `FixedBuffer`

*Var*

## `Mix`

*Var*

## `MixImpl`

*Var*

## `Mult`

*Var*

## `MultImpl`

*Var*

## `Mux`

*Var*

## `PromiseBuffer`

*Var*

## `Pub`

*Var*

## `PubImpl`

*Var*

## `SlidingBuffer`

*Var*

## `admix`

*Function*

```clojure
(admix mix ch)
```

<pre class="docstring">Add ch to the mix.</pre>

## `admix*`

*Function*

```clojure
(admix* m ch)
```

## `alt!`

*Macro*

```clojure
(alt! & clauses)
```

<pre class="docstring">In a go block, as alts! over the clauses' ports, then the result of the
clause whose port completed: each clause is a port (or a vector of
ports, [channel value] for a put) and an expression, or ([v] body) or
([v port] body) to bind the value and port.</pre>

## `alt!!`

*Macro*

```clojure
(alt!! & clauses)
```

<pre class="docstring">As alt!, waiting instead of parking.</pre>

## `alts!`

*Macro*

```clojure
(alts! ports & opts)
```

<pre class="docstring">In a go block, the first of ports (channels to take from, [channel
value] to put) to complete, as [value port]: a take's value, or a put's
true or false. With :default, its value as [value :default] when none
can complete now; with :priority true, ports are tried in order.</pre>

## `alts!!`

*Function*

```clojure
(alts!! ports & {:as opts})
```

<pre class="docstring">As alts!, waiting for a port instead of parking.</pre>

## `buffer`

*Function*

```clojure
(buffer n)
```

<pre class="docstring">A fixed buffer of size n: when it is full, puts wait.</pre>

## `chan`

*Function*

```clojure
(chan)
(chan buf-or-n)
(chan buf-or-n xform)
(chan buf-or-n xform ex-handler)
```

<pre class="docstring">A channel, with a buffer when buf-or-n is one or a size, else
unbuffered: a put waits for a take. Values put go through xform, a
transducer, when given (it needs a buffer); an exception there goes to
ex-handler, whose value, unless nil, is put.</pre>

## `close!`

*Function*

```clojure
(close! chan)
```

<pre class="docstring">Close the channel: puts are refused, waiting and buffered puts are
still taken, and then takes get nil.</pre>

## `dropping-buffer`

*Function*

```clojure
(dropping-buffer n)
```

<pre class="docstring">A buffer of size n that drops a new value when it is full: puts never
wait.</pre>

## `go`

*Macro*

```clojure
(go & body)
```

<pre class="docstring">Run body asynchronously, parking (not blocking a thread) at &lt;!, &gt;! and
alts!. Returns a channel that gets body's value, unless nil, and then
closes.</pre>

## `go-loop`

*Macro*

```clojure
(go-loop bindings & body)
```

<pre class="docstring">(go (loop bindings body...)).</pre>

## `into`

*Function*

```clojure
(into coll ch)
```

<pre class="docstring">A channel that gets coll with the values taken from ch conj'd onto it,
once ch closes.</pre>

## `map`

*Function*

```clojure
(map f chs)
(map f chs buf-or-n)
```

<pre class="docstring">A channel that gets f applied to one value taken from each of chs, in
turn; it closes when any of them does.</pre>

## `merge`

*Function*

```clojure
(merge chs)
(merge chs buf-or-n)
```

<pre class="docstring">A channel that gets the values taken from every channel of chs, and
closes once they all have.</pre>

## `mix`

*Function*

```clojure
(mix out)
```

<pre class="docstring">A mix onto out: the values taken from the channels added to it (admix)
are put on out; toggle solos, mutes (reads, drops) or pauses (stops
reading) channels.</pre>

## `mult`

*Function*

```clojure
(mult ch)
```

<pre class="docstring">A mult of ch: every value taken from ch is put on every channel tapped
to it, all of them taking it before the next; with no taps, values are
dropped. Taps close when ch does, unless tapped with close? false.</pre>

## `muxch*`

*Function*

```clojure
(muxch* _)
```

## `offer!`

*Function*

```clojure
(offer! port val)
```

<pre class="docstring">Put val on port now if it has room: true, nil when it has none, false
when it is closed.</pre>

## `onto-chan!`

*Function*

```clojure
(onto-chan! ch coll)
(onto-chan! ch coll close?)
```

<pre class="docstring">Put coll's items on ch, then close it unless close? is false. Returns a
channel that closes when they are all put.</pre>

## `onto-chan!!`

*Function*

```clojure
(onto-chan!! ch coll)
(onto-chan!! ch coll close?)
```

<pre class="docstring">As onto-chan!, on a thread: for a coll that may block.</pre>

## `pipe`

*Function*

```clojure
(pipe from to)
(pipe from to close?)
```

<pre class="docstring">Put the values taken from from onto to; close to when from closes,
unless close? is false. Returns to.</pre>

## `pipeline`

*Function*

```clojure
(pipeline n to xf from)
(pipeline n to xf from close?)
(pipeline n to xf from close? ex-handler)
```

<pre class="docstring">Take values from from, run them through xf with parallelism n, and put
the results on to, in order; close to when from closes, unless close? is
false.</pre>

## `pipeline-async`

*Function*

```clojure
(pipeline-async n to af from)
(pipeline-async n to af from close?)
```

<pre class="docstring">As pipeline, with af an asynchronous function of a value and a channel
that puts the results on it and closes it.</pre>

## `pipeline-blocking`

*Function*

```clojure
(pipeline-blocking n to xf from)
(pipeline-blocking n to xf from close?)
(pipeline-blocking n to xf from close? ex-handler)
```

<pre class="docstring">As pipeline, for an xf that blocks.</pre>

## `poll!`

*Function*

```clojure
(poll! port)
```

<pre class="docstring">A value taken from port now, or nil when there is none.</pre>

## `promise-chan`

*Function*

```clojure
(promise-chan)
(promise-chan xform)
(promise-chan xform ex-handler)
```

<pre class="docstring">A channel that keeps the first value put for every take, after it is
closed too; later puts are dropped.</pre>

## `pub`

*Function*

```clojure
(pub ch topic-fn)
(pub ch topic-fn buf-fn)
```

<pre class="docstring">A pub of ch: each value taken from ch goes to the channels subscribed
to its topic, (topic-fn value); buf-fn gives a topic's buffer.</pre>

## `put!`

*Function*

```clojure
(put! port val)
(put! port val fn1)
(put! port val fn1 on-caller?)
```

<pre class="docstring">Put val on port asynchronously; fn1, when given, is called with the
put's result. True, or false when port is closed.</pre>

## `reduce`

*Function*

```clojure
(reduce f init ch)
```

<pre class="docstring">f reduced over the values taken from ch until it closes, from init.
Returns a channel that gets the result.</pre>

## `sliding-buffer`

*Function*

```clojure
(sliding-buffer n)
```

<pre class="docstring">A buffer of size n that drops its oldest value to take a new one when
it is full: puts never wait.</pre>

## `solo-mode`

*Function*

```clojure
(solo-mode mix mode)
```

<pre class="docstring">Whether channels not soloed are :mute'd or :pause'd while any is.</pre>

## `solo-mode*`

*Function*

```clojure
(solo-mode* m mode)
```

## `split`

*Function*

```clojure
(split p ch)
(split p ch t-buf-or-n f-buf-or-n)
```

<pre class="docstring">[true-chan false-chan]: the values taken from ch, each on the first when
(p value), else the second; both close when ch does.</pre>

## `sub`

*Function*

```clojure
(sub p topic ch)
(sub p topic ch close?)
```

<pre class="docstring">Subscribe ch to topic of the pub. Returns ch.</pre>

## `sub*`

*Function*

```clojure
(sub* p v ch close?)
```

## `take`

*Function*

```clojure
(take n ch)
(take n ch buf-or-n)
```

<pre class="docstring">A channel that gets the first n values taken from ch and then closes.</pre>

## `take!`

*Function*

```clojure
(take! port fn1)
(take! port fn1 on-caller?)
```

<pre class="docstring">Take a value from port asynchronously, calling fn1 with it (nil when
port is closed).</pre>

## `tap`

*Function*

```clojure
(tap mult ch)
(tap mult ch close?)
```

<pre class="docstring">Tap ch to the mult: it gets mult's values. Returns ch.</pre>

## `tap*`

*Function*

```clojure
(tap* m ch close?)
```

## `thread`

*Macro*

```clojure
(thread & body)
```

<pre class="docstring">(thread-call (fn [] body...)).</pre>

## `thread-call`

*Function*

```clojure
(thread-call f)
```

<pre class="docstring">Run f on another thread, returning at once. Returns a channel that gets
f's value, unless nil, and then closes.</pre>

## `timeout`

*Function*

```clojure
(timeout msecs)
```

<pre class="docstring">A channel that closes after msecs milliseconds.</pre>

## `to-chan!`

*Function*

```clojure
(to-chan! coll)
```

<pre class="docstring">A channel that gets coll's items and then closes.</pre>

## `to-chan!!`

*Function*

```clojure
(to-chan!! coll)
```

<pre class="docstring">As to-chan!, on a thread: for a coll that may block.</pre>

## `toggle`

*Function*

```clojure
(toggle mix state-map)
```

<pre class="docstring">Set the :solo, :mute and :pause states of the mix's channels, as a map
of channel to state map; channels not in the mix are added.</pre>

## `toggle*`

*Function*

```clojure
(toggle* m state-map)
```

## `transduce`

*Function*

```clojure
(transduce xform f init ch)
```

<pre class="docstring">As reduce, through xform, finishing with (f result).</pre>

## `unblocking-buffer?`

*Function*

```clojure
(unblocking-buffer? buff)
```

<pre class="docstring">Whether puts to buff never wait: a sliding or dropping buffer.</pre>

## `unmix`

*Function*

```clojure
(unmix mix ch)
```

<pre class="docstring">Remove ch from the mix.</pre>

## `unmix*`

*Function*

```clojure
(unmix* m ch)
```

## `unmix-all`

*Function*

```clojure
(unmix-all mix)
```

<pre class="docstring">Remove every channel from the mix.</pre>

## `unmix-all*`

*Function*

```clojure
(unmix-all* m)
```

## `unsub`

*Function*

```clojure
(unsub p topic ch)
```

<pre class="docstring">Unsubscribe ch from topic of the pub.</pre>

## `unsub*`

*Function*

```clojure
(unsub* p v ch)
```

## `unsub-all`

*Function*

```clojure
(unsub-all p)
(unsub-all p topic)
```

<pre class="docstring">Unsubscribe every channel from the pub, or from topic of it.</pre>

## `unsub-all*`

*Function*

```clojure
(unsub-all* p)
(unsub-all* p v)
```

## `untap`

*Function*

```clojure
(untap mult ch)
```

<pre class="docstring">Untap ch from the mult.</pre>

## `untap*`

*Function*

```clojure
(untap* m ch)
```

## `untap-all`

*Function*

```clojure
(untap-all mult)
```

<pre class="docstring">Untap every channel from the mult.</pre>

## `untap-all*`

*Function*

```clojure
(untap-all* m)
```

