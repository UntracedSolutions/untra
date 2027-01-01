---
name: untra
description: Fetch web pages as compact markdown or text through the Untra MCP tool `fetch`, with a browser-like network fingerprint and cookie sessions. Use when you need the contents of a URL (docs, articles, listings) and want fewer tokens than a raw download, or when plain fetching is blocked. For pages that need JavaScript, use the full-mode tools `navigate`, `snapshot`, `evaluate`.
license: UNLICENSED
---

# Using Untra economically

Untra is an MCP server (`untra mcp`). `fetch` makes one browser-like GET request, follows redirects, and returns the page converted to text without running page JavaScript: content built client-side will be missing. For such pages use the full-mode tools below.

## When to prefer `fetch`

- You need the readable content of a URL: documentation, articles, README pages, listings.
- A plain download is blocked or returns a stub, and the site accepts a normal browser fingerprint.
- Prefer it over a generic web tool when you want controlled output size and paging.

## Parameters

- `url` (required): absolute URL.
- `format`: `markdown` (default, keeps headings, lists, links, tables), `text` (smallest, no links), `html` (decoded source).
- `max_chars`: default 20000, at most 100000. Start small (for example 4000-8000) when you only need a quick look.
- `cursor`: character offset taken from `next_cursor` of the previous reply; repeat the same `url` and `format` to read the next part.

## Saving tokens

- Use `markdown` for reading and following links, `text` when links do not matter.
- Do not ask for `html` unless you must inspect markup, attributes or scripts. It is the largest format.
- Read the header lines first: `status`, `title`, `chars: N of M`. If `M` is much larger than you need, stop or narrow your request instead of paging through everything.
- Page with `cursor` only while the content still matters. Repeated calls with `cursor` inside about two minutes are served from memory without a new request.
- A call without `cursor` (or after the cache expired) makes a fresh request.

## Full mode: pages with JavaScript

Use only when `fetch` returns an empty shell. Tools share one current page:

- `navigate {url, wait_ms?}`: opens the page, runs its scripts, waits for load and an idle event loop (`wait_ms`, default 1000, at most 30000). Returns final url, status, title, script error count. Replaces the previous page.
- `snapshot {format?, max_chars?}`: current content as markdown or text, including what scripts added; form controls appear as `[input type=text name="q" value="..."]`. Cut at `max_chars`.
- `evaluate {expression, await_promise?}`: runs JavaScript in the page and returns JSON; a thrown exception is a tool error. Prefer a small expression that extracts what you need over a full snapshot.
- `console_messages {}`: script errors since navigation (console.* output is not captured).
- `close {}`: closes the current page.

A hung page is discarded after a time limit; call `navigate` again. Only http(s) URLs; private addresses are refused like in `fetch`.

## Sessions and cookies

Cookies live for the lifetime of the server process. If the user configured a session directory (`--session`), they persist across runs. Do not ask the user for passwords or put credentials in URLs; if a page needs a login, say so.

## Errors

Errors come back as text with `isError`. A status of 400 or above includes the page title. Private and local addresses are refused unless the user enabled them. Do not retry blindly; report what the error says.
