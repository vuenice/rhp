//! Canonical compact stdlib facade reference for `rhp spec --agent`.
//! Covers all built-in facades dispatched in `src/vm/facade.rs` and submodules.

pub const FACADES_SECTION: &str = r#"## 3. Stdlib Facades (Static Calls: `use Facade; Facade::method(...)`)

### Strings, Runes, Parsing & Encoding
- `Str`: `len(s): int`, `byteLen(s): int`, `runeLen(s): int`, `graphemeLen(s): int`, `runes(s): list`, `fromRunes(runes): string`, `byteAt(s, i): int`, `fromByte(b): string`, `utf8(s)`, `bytes(s)`, `mbStrlen(s)`, `mbSubstr(s, start, len?)`, `contains(h, n): bool`, `startsWith(h, n): bool`, `endsWith(h, n): bool`, `upper(s)`, `lower(s)`, `trim(s)`, `split(s, delim)`, `replace(s, from, to)`, `compare(a, b)`, `strcmp`, `strcasecmp`, `strncmp`, `strncasecmp`, `digit(s)`, `alpha(s)`, `alnum(s)`, `convertEncoding(s, to, from?)`, `detectEncoding(s)`
- `Rune`: `from(cp: int): rune`, `tryFrom(cp): rune?`, `ofFirst(s): rune`, `toInt(r): int`, `toString(r): string`, `utf8Len(r): int`, `isAlpha(r)`, `isDigit(r)`, `isAlnum(r)`, `isWhitespace(r)`, `isAscii(r)`, `isUpper(r)`, `isLower(r)`, `isPunct(r)`, `isControl(r)`, `toUpper(r)`, `toLower(r)`, `width(r): int`
- `Regex`: `isValid(pat): bool`, `testString(pat, s): bool`, `match(pat, s): RegexMatch?`, `replace(pat, repl, s): string`, `escape(s): string`
- `RegexMatch`: `get(m, idx): string?`, `first(m): string?`
- `Html`: `specialChars(s)`, `specialCharsDecode(s)`, `stripTags(s, allowed?)`, `entities(s)`, `entityDecode(s)`, `clean(s)`, `tag(name, attrs?, body?)`, `attributes(arr)`
- `URL` (`Url`): `to(path)`, `parseUrl(u)`, `scheme(u)`, `host(u)`, `port(u)`, `user(u)`, `pass(u)`, `path(u)`, `query(u)`, `fragment(u)`, `httpBuildQuery(arr)`, `parseQuery(s)`, `base64Encode(s)`, `base64Decode(s)`, `base64UrlEncode(s)`, `base64UrlDecode(s)`, `encode(s)`, `decode(s)`, `rawUrlEncode(s)`, `rawUrlDecode(s)`
- `Json`: `encode(v, flags?): string`, `decode(s, assoc?): mixed`, `validate(s): bool`, `parse(s)`, `serialize(v)`
- `Csv`: `parse(s)`, `parseRow(line)`, `generate(rows)`, `formatRow(row)`, `readFile(path)`, `writeFile(path, rows)`, `open(path, mode)`, `close(h)`, `fgetcsv(h)`, `fputcsv(h, row)`, `feof(h)`, `rewind(h)`, `memory()`

### Collections, Primitives & Validation
- `Arr` (`Array`): `list(...$v)`, `from(v)`, `range(start, end, step?)`, `wrap(v)`, `repeat(v, n)`, `first(a)`, `last(a)`, `firstKey(a)`, `lastKey(a)`, `sum(a)`, `product(a)`, `fill(start, count, v)`, `fillKeys(keys, v)`, `pad(a, size, v)`, `flatten(a, depth?)`, `chunk(a, size)`, `pluck(a, key)`, `sort(a)`, `natsort(a)`, `natcasesort(a)`, `flip(a)`, `compareJson(a, b)`, `compareRef(a, b)`, `compareJoined(a, b)`, `compareUnordered(a, b)`
- `Int`: `from(v)`, `i64(v)`, `parse(s, radix?)`, `compare(a, b)`, `abs(n)`, `min(...$v)`, `max(...$v)`, `clamp(n, min, max)`, `random(min, max)`
- `Float`: `from(v)`, `f64(v)`, `parse(s)`, `compare(a, b)`, `round(n, prec?)`, `floor(n)`, `ceil(n)`, `abs(n)`, `format(n, dec?)`, `min(...$v)`, `max(...$v)`, `random()`, `add`/`sub`/`mul`/`div`, `bAdd`/`bSub`/`bMul`/`bDiv`/`bccomp` (arbitrary-precision Decimal)
- `Bool`: `compare(a, b): int`
- `Validate`: `null(v)`, `int(v)`, `bool(v)`, `float(v)`, `numeric(v)`, `scalar(v)`, `resource(v)`, `isA(v, class): bool`
- `Uniq`: `uuid4()`, `uuid5(ns, name)`, `uuid7()`, `uuid3(ns, name)`, `uniqid(prefix?)`, `isValid(s)`, `version(s)`, `parse(s)`, `nil()`, `max()`, `dns()`, `url()`, `oid()`, `x500()`
- `Binary`: `bin2hex(b)`, `hex2bin(h)`, `randomBytes(n)`
- `Compress`: `zlib(b)`, `unzlib(b)`, `gzip(b)`, `gunzip(b)`

### Files, Paths & Sockets
- `File`: `read(p)`, `getContent(p)`, `readBytes(p)`, `write(p, data)`, `exists(p): bool`, `delete(p)`, `rmdir(p)`, `copy(src, dst)`, `rename(src, dst)`, `chmod(p, mode)`, `parseMode(m)`, `mkdir(p, mode?, rec?)`, `chown(p, u)`, `touch(p)`, `mimeType(p)`, `guessExtension(p)`, `extension(p)`, `type(p)`, `size(p): int`, `name(p)`, `basename(p)`, `dirname(p)`, `realpath(p)`, `isFile(p)`, `isDirectory(p)`
- `AFile` (async): `read(p)`, `readBytes(p)`, `write(p, data)`, `exists(p)`, `delete(p)`, `copy(src, dst)`, `rename(src, dst)`, `append(p, data)`, `size(p)`, `mimeType(p)`, `guessExtension(p)`, `extension(p)`, `type(p)`, `chmod(p, mode)`, `mkdir(p)`, `sysGetTempDir()`, `createTempDirectory()`, `tempnam(dir, prefix)`, `realpath(p)`
- `Path`: `basename(p)`, `dirname(p)`, `extname(p)`, `isAbsolute(p): bool`, `parse(p)`, `tempDir()`, `glob(pattern)`
- `Socket`: `server(addr)`, `getName(sock)`, `close(sock)`

### HTTP, Web, Views & Database
- `HTTP` (`Http`): `get(url, opts?)`, `post(url, data?, opts?)`, `withHeaders(h)`, `withToken(tok)`, `withBasicAuth(u, p)`, `timeout(sec)`, `connectTimeout(sec)`, `asJson()`, `asForm()`, `withoutVerifying()`
- `AHTTP` (`AHttp`) (async): `get(url, opts?)`, `withHeaders(h)`
- `Request`: `get(k, def?)`, `query(k, def?)`, `body()`, `all()`, `only(keys)`, `format()`, `has(k)`, `set(k, v)`, `merge(arr)`, `file(k)`, `hasFile(k)`, `files()`, `header(k)`, `headers()`, `server(k?)`, `cookie(k)`, `cookies()`, `session(k?)`, `hasSession(k)`, `bearerToken()`, `method()`, `ip()`, `host()`, `clear()`
- `Response`: `json(data, status?)`, `html(body, status?)`, `make(body, status?, headers?)`, `redirect(url, status?)`, `noContent(status?)`, `download(path, name?)`, `status(code)`, `cookie(...)`, `rawCookie(...)`, `header(k, v)`, `withoutHeader(k)`, `headerSent()`, `withHeaders(h)`, `getStatusCode()`, `getContent()`, `setContent(c)`, `getHeaders()`, `clear()`
- `Session`: `get(k, def?)`, `set(k, v)`, `has(k): bool`, `all()`, `forget(k)`, `clear()`
- `Cookie`: `get(k, def?)`, `set(k, v, mins?)`, `make(k, v, mins?)`, `has(k): bool`, `all()`, `forget(k)`, `clear()`
- `WebSocket` (`Ws`): `isUpgrade()`, `acceptKey(key)`, `broadcast(msg)`, `broadcastTo(ch, msg)`, `send(id, msg)`, `sendBinary(id, bytes)`, `clients()`, `connectionIds()`, `channels()`, `subscribe(id, ch)`, `unsubscribe(id, ch)`, `close(id)`
- `View` (`Rade`): `render(name, data?)`, `renderString(tpl, data?)`, `exists(name): bool`, `compile(name)`, `clearCache()`, `cache(dir?)`
- `Image`: `make(src)`
- `Ip`: `toLong(ip): int`, `fromLong(n): string`
- `DB`: `connection(name)`, `table(t)`, `raw(sql, params?)`, `select(sql, params?)`, `insert(sql, params?)`, `update(sql, params?)`, `delete(sql, params?)`, `find(table, id)`
- `ADB` (async): `table(t)`, `raw(sql, params?)`, `select(sql, params?)`, `insert(sql, params?)`, `find(table, id)`

### Async, Memory, Time, Crypto & Telemetry
- `Future`: `value(v)`, `error(e)`, `delayed(ms, v)`, `all(futures)`, `any(futures)`, `timeout(f, ms)`, `delay(ms)`, `run(fn)`, `defer(fn)`
- `Task`: `dispatch(fn)`, `blocking(fn)`
- `Fiber`: `current()`, `isFiber()`, `yield(v?)`, `stats()`, `context()`, `all()`
- `Semaphore`: `create(permits: int)`, `available(sem): int`
- `Memory`: `usage()`, `peak()`, `isGcFree()`, `gcRuns()`, `gcPauseMs()`, `cowDetachments()`, `liveObjects()`, `stats()`, `resetPeak()`, `assertThreadSafe()`, `leakCheck()`, `scope()`, `arenaStats()`, `resetArena()`
- `Weak`: `to(obj)`, `get(weak)`, `isValid(weak): bool`
- `Time`: `now()`, `today()`, `yesterday()`, `tomorrow()`, `parse(s)`, `create(...)`, `createFromTimestamp(ts)`, `createFromFormat(fmt, s)`, `format(fmt)`, `toISOString()`, `toDateTimeString()`, `diffInSeconds`/`Minutes`/`Hours`/`Days`, `addDay`/`Month`/`Year`/`Hour`/`Minute`/`Second`, `subDay`/`Month`/`Year`, `startOfDay`/`Month`/`Year`, `endOfDay`/`Month`/`Year`, `sleep(s)`, `sleepMs(ms)`, `setTestNow(t)`
- `Duration`: `y`/`mo`/`w`/`d`/`h`/`i`/`s`/`ms`, `year`/`month`/`week`/`day`/`hour`/`minute`/`second`/`millisecond`/`microsecond`, `format`, `forHumans`, `total`, `add`, `sub`, `invert`, `abs`, `compare`, `toArray`
- `Crypt`: `hash(algo, s)`, `hashHmac(algo, s, key)`, `opensslEncrypt(...)`, `opensslDecrypt(...)`, `randomBytes(n)`, `randomHex(n)`, `md5(s)`, `sha1(s)`, `sha256(s)`, `sha512(s)`, `hashAlgos()`, `opensslCipherMethods()`
- `Trace` (`Telemetry`): `startSpan(name)`, `endSpan(span?)`, `currentSpan()`, `traceId()`, `spanId()`, `setAttribute(k, v)`, `addEvent(name, attrs?)`, `recordException(e)`, `setStatus(code, msg?)`, `counter(name, v?)`, `gauge(name, v)`, `histogram(name, v)`, `exportOtlp()`, `exportSentry()`, `exportDatadog()`, `configure(opts)`
- `Log`: `debug`/`info`/`notice`/`warn`/`error`/`critical`/`alert`/`emergency(msg, ctx?)`, `log(lvl, msg, ctx?)`, `channel(name)`, `setLevel(lvl)`, `fake()`, `restore()`, `assertLogged(msg)`
- `Sys`: `isset(v)`, `empty(v)`, `sleep(s)`, `usleep(us)`, `exit(code?)`, `die(msg?)`, `env(k, def?)`, `os()`, `version()`, `timestamp()`, `disk_free_space(p)`, `disk_total_space(p)`
- `Debug`: `print(v)`, `println(v)`, `dump(v)`, `dd(...$v)`, `format(v)`, `type(v): string`
- `Reflect`: `classExists(name): bool`, `functionExists(name): bool`
- `Glob`: `getClass(v)`, `match(pat, s)`, `customHelper(name, fn)`
"#;
