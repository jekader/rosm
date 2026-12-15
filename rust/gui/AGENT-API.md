# ROSM agent API

ROSM can be driven by an AI agent or any program through one versioned JSON
command surface, served either as a loopback HTTP API or as an MCP server over
stdio. This is the ROSM answer to JOSM's RemoteControl plus its Scripting
plugin, with the ergonomics an agent needs: typed requests and replies, one
undoable command per edit batch, structured refusals, revision-stamped events
and no GUI required.

The command surface lives in `rosm-core` (`src/agent/mod.rs`) and owns an
`Editor`, the selection, the view and the layer metadata. The HTTP transport is
`src/agent/http.rs` and the MCP server `src/agent/mcp.rs`; neither adds a second
edit engine. An edit batch is converted to the ABI v2.4 plugin op list and goes
through `Editor::apply_map_mode_ops`, so undo, redo, dirty and revision behave
exactly as in the GUI.

```
agent (MCP or HTTP) -> AgentSession -> Editor (one undoable command)
                              |-> selection / view / layers
```

## Starting a session

Both modes are headless and off by default; nothing listens unless you ask.

```sh
# MCP over stdin/stdout, optionally opening a file and allowing saves.
rosm-gui --mcp [--allow-write-dir DIR] [map.osm]

# Loopback HTTP API with a bearer token.
rosm-gui --agent-http 8112 --token secret [--allow-write-dir DIR] [map.osm]
```

The HTTP mode prints `agent HTTP API listening on http://127.0.0.1:<port>/api/v1/`
to stderr; port `0` picks a free port. The MCP mode speaks only JSON-RPC on
stdout, so all diagnostics go to stderr. `--mcp` and `--agent-http` are
mutually exclusive in practice: the first one returns after serving stdio, the
second parks until the process is killed.

MCP is the simpler useful mode and the one implemented first: it needs no
token, no port and no client library, and `rosm-gui --mcp map.osm` is a
complete offscreen editing session. Attaching MCP to a *running* GUI instance
through `--remote <port> --token <t>` is not implemented yet; the HTTP API is
already there for clients that want to talk to a separate process.

## Command surface

Every method takes one JSON object of parameters and returns
`{"api":1,"revision":<n>,"result":...}` or
`{"api":1,"revision":<n>,"error":{"code":"...","message":"..."}}`.

| Method | Parameters | Result |
| --- | --- | --- |
| `state` | none | revision, editor revision, active layer, layers, view, selection, path, dirty, undo/redo labels, active imagery |
| `objects` | `bbox`, `ids`, `selection`, `limit`, `offset`, `include_deleted` | one page of nodes/ways/relations plus `total`/`returned`/`truncated`/`next_offset` |
| `edit` | `ops` (ABI v2.4 list) | new ids, changed ids, selection, messages, `status`, revision |
| `undo` / `redo` | none | `changed`, `label`, revision, `can_undo`, `can_redo`, selection |
| `save` | optional `path` | saved path, byte count, revision |
| `open` | `path` | path, primitive counts, revision, view |
| `view` | `center`, `zoom`, `bbox` or `selection` | the view with its computed bounds |
| `search` | `query`, optional `select`, `limit` | matching ids, `total`, `truncated` |
| `validate` | none | findings with ids, severity summary, `truncated` |
| `screenshot` | optional `width`, `height` | base64 PNG, width, height, byte count |
| `imagery` | `action` = `add`/`list`/`set`/`activate`/`remove` plus fields | the imagery layers and the active one |
| `events` | optional `since`, `wait`, `limit` | revision-stamped events, `timed_out` |

### `state`

```json
{"api":1,"revision":4,"editor_revision":3,"active_layer":1,
 "layers":[{"id":1,"kind":"data","name":"map.osm","visible":true,"opacity":1.0,"count":120},
           {"id":2,"kind":"imagery","name":"Imagery 1","visible":true,"opacity":1.0,"count":0}],
 "view":{"center":{"lat":52.5,"lon":13.4},"zoom":14.2,
         "bounds":{"min_lat":52.49,"min_lon":13.39,"max_lat":52.51,"max_lon":13.41}},
 "selection":[{"type":"node","id":7}],"path":"/data/map.osm","dirty":true,
 "can_undo":true,"can_redo":false,"undo_label":"Plugin map mode",
 "redo_label":null,"active_imagery":1}
```

`revision` is the monotonic session revision stamped on events; `editor_revision`
is the editor's own counter, so a client can correlate the two. The headless
session has one data layer (id 1); imagery layers follow with ids 2, 3, ...

### `objects`

Filters combine: `ids` and `selection` restrict, `bbox` keeps primitives whose
geometry intersects the box. `ids` accept `node/1`, `node:1`, `n1` and the like.
Paging is over one unified node, way, relation list.

```json
{"bbox":{"min_lat":52.4,"min_lon":13.3,"max_lat":52.6,"max_lon":13.5},
 "limit":100,"offset":0,"include_deleted":false}
```

```json
{"nodes":[{"id":1,"lat":52.5,"lon":13.4,"tags":{"amenity":"bench"},
           "deleted":false,"modified":false,"version":2}],
 "ways":[{"id":10,"nodes":[1,2],"tags":{"building":"yes"},
          "deleted":false,"modified":true,"version":0}],
 "relations":[{"id":20,"members":[{"type":"way","id":10,"role":"outer"}],
               "tags":{},"deleted":false,"modified":false,"version":1}],
 "total":3,"returned":3,"truncated":false,"next_offset":null}
```

`limit` defaults to 1,000 and is capped at 10,000.

### `edit`

`ops` is the ABI v2.4 op list, the same JSON a WASM map mode returns:

| Op | Fields | Notes |
| --- | --- | --- |
| `add_node` | `lat`, `lon`, `tags`, `as` | creates a node; `as` names it for later ops |
| `add_way` | `nodes`, `tags`, `select`, `as` | `nodes` entries are an id, `{"lat","lon"}` or `{"ref":"name"}`; equal new coordinates reuse one node, so a closed ring stays closed; `select:true` selects the created way |
| `insert_node` | `way`, `lat`, `lon`, `as` | inserts into the nearest segment within 5 m |
| `set_tags` | `type`, `id`, `tags` | merges the keys into the primitive |
| `add_member` / `remove_member` | `relation`, `type`, `id`, `role` | `id` is a number or `{"ref":"name"}` |
| `delete` | `type`, `id` | refused while a live way or relation references it |
| `select` / `clear_selection` | `type`, `id` / none | changes the session selection, no undo step |
| `message` | `text` | returned in `messages`, no undo step |

Limits are the plugin ABI's: at most 4,096 ops per batch, 2,000 node entries per
`add_way`, 32 refs per batch, 64-byte ref names, 64 membership/delete ops,
255-byte roles, 255 tags per op with 255-byte keys and values, and finite WGS84
coordinates. The whole batch is one undoable command: if any op is refused,
nothing changes and no undo entry is added.

```json
{"ops":[{"op":"add_way",
         "nodes":[{"lat":52.51,"lon":13.41},{"lat":52.51,"lon":13.411},
                  {"lat":52.511,"lon":13.411},{"lat":52.51,"lon":13.41}],
         "tags":{"building":"yes"},"select":true}]}
```

```json
{"nodes_added":[-11,-12,-13],"ways_added":[-4],"ways_changed":[],
 "tags_changed":[],"members_changed":[],"deleted":[],
 "selection":[{"type":"way","id":-4}],"messages":[],
 "status":"applied","revision":5}
```

### `view`

Exactly one of: `bbox` frames a box, `selection:true` frames the selection,
`center`/`zoom` sets the view. Zoom is JOSM-style: at zoom `z` one 256-point
tile spans `360 / 2^z` degrees of longitude over a nominal 1024x768 canvas.

```json
{"center":{"lat":52.5,"lon":13.4},"zoom":14}
```

### `search`

The existing JOSM search grammar (`type:way`, `building`, `key=value`,
`key~value`, `selected`, `modified`, `user:name`, `role:outer`, `and`/`or`,
negation, parentheses). With `select:true` the matches replace the selection.

### `validate`

Runs every core validator check and returns the findings with their primitive
ids. The first 10,000 findings are listed; `total` and `truncated` describe the
rest.

### `screenshot`

Renders the document, view and selection to a PNG through the offscreen wgpu
renderer and returns it base64-encoded in JSON (MCP turns it into an image
content block). `rosm-gui` supplies the renderer; a plain `rosm-core` session
answers `unavailable`. The default is 1024x768 and each side is capped at 4096.

### `imagery`

`add` validates an `http(s)` URL (2,048 bytes), opacity 0..1 and an offset
within ±360; `list`, `set`, `activate` and `remove` manage the remembered
layers. Imagery is metadata only: the API never fetches tiles, so it cannot
leak a network request from an edit session.

### `events`

The session keeps the last 1,024 change events (`edit`, `undo`, `redo`, `open`,
`save`, `view`, `selection`, `imagery`), each stamped with the session revision.
`since` filters to later events. Over HTTP, `wait=<seconds>` long-polls until
the next change or the timeout (at most 30 s):

```sh
curl -s -H "Authorization: Bearer secret" \
  "http://127.0.0.1:8112/api/v1/events?since=4&wait=30"
```

## HTTP API

Route prefix `/api/v1/`, `POST` with a JSON parameter object for every method,
and `GET` for the read-only methods (`state`, `objects`, `events`, `search`,
`validate`) with query parameters. Responses are JSON with the same envelope
as the command surface; the HTTP status repeats the error class.

```sh
TOKEN=secret
curl -s -H "Authorization: Bearer $TOKEN" http://127.0.0.1:8112/api/v1/state

curl -s -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"ops":[{"op":"add_node","lat":52.5,"lon":13.4,"tags":{"amenity":"bench"}}]}' \
  http://127.0.0.1:8112/api/v1/edit

curl -s -H "Authorization: Bearer $TOKEN" \
  "http://127.0.0.1:8112/api/v1/objects?bbox=52.4,13.3,52.6,13.5&limit=10"
```

GET query parameters: `objects` takes `bbox=minlat,minlon,maxlat,maxlon`,
`ids=node/1,way/2`, `selection=true`, `limit`, `offset`, `include_deleted`;
`events` takes `since`, `wait`, `limit`; `search` takes `query`, `select`,
`limit`.

| Status | Meaning |
| --- | --- |
| 200 | the call succeeded |
| 400 | malformed request, unknown query parameter or invalid parameters |
| 401 | missing or wrong token |
| 403 | a path outside the opened files and the write directory |
| 404 | unknown method or missing file |
| 409 | a state conflict |
| 413 | body over 1 MiB |
| 422 | the editor refused the edit; nothing changed |
| 503 | a capability is unavailable (for example screenshot without a renderer) |

### Error codes

| Code | Meaning |
| --- | --- |
| `bad_request` | the request is malformed |
| `unknown_method` | no method has that name |
| `invalid_params` | a parameter is missing, out of range or the wrong type |
| `not_found` | a primitive, file or layer does not exist |
| `refused` | the editor refused the edit; the document is unchanged |
| `conflict` | the request conflicts with the current state |
| `path_not_allowed` | a path outside the opened files and the write directory |
| `unavailable` | the feature needs a capability this session lacks |
| `payload_too_large` | the request body is over the cap |
| `unauthorized` | the token is missing or wrong |
| `internal` | an unexpected failure inside the server |

## MCP server

`rosm-gui --mcp [map.osm]` speaks MCP JSON-RPC 2.0, one message per line, on
stdin/stdout. It implements protocol version **2025-06-18** (`2025-03-26` and
`2024-11-05` are answered with their own version when a client asks for them),
with the `tools` and `resources` capabilities:

- `initialize`, `notifications/initialized`, `ping`, `shutdown`, `exit`
- `tools/list` and `tools/call`
- `resources/list` and `resources/read`

Every tool name is a command-surface method, so there is one table to learn:

| Tool | Arguments | Returns |
| --- | --- | --- |
| `state` | `{}` | the state JSON |
| `objects` | `bbox`, `ids`, `selection`, `limit`, `offset`, `include_deleted` | one page |
| `edit` | `{"ops":[...]}` | the edit report |
| `undo` / `redo` | `{}` | the history reply |
| `save` | optional `path` | the saved path |
| `open` | `path` | the opened file |
| `view` | `center`, `zoom`, `bbox`, `selection` | the view |
| `search` | `query`, `select`, `limit` | the matching ids |
| `validate` | `{}` | the findings |
| `screenshot` | `width`, `height` | an image content block (base64 PNG) plus size text |
| `imagery` | `action` and fields | the imagery layers |
| `events` | `since`, `wait`, `limit` | the event list |

Tools answer with MCP content blocks: `{"type":"text","text":"<JSON>"}` for data,
or `{"type":"image","data":"<base64>","mimeType":"image/png"}` for a
screenshot. A refused command is a successful JSON-RPC result with
`"isError":true` and the structured error as text, so the agent can read the
code and retry. Protocol errors use the JSON-RPC codes: `-32700` parse error,
`-32600` invalid request, `-32601` method not found, `-32602` invalid params,
`-32603` internal error.

Resources expose read-only state without a tool call:
`rosm://state`, `rosm://selection`, `rosm://layers` and `rosm://events`.

A client configuration:

```json
{
  "mcpServers": {
    "rosm": {
      "command": "rosm-gui",
      "args": ["--mcp", "/data/map.osm", "--allow-write-dir", "/data"]
    }
  }
}
```

A transcript:

```
-> {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"agent","version":"1"}}}
<- {"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{"listChanged":false},"resources":{"subscribe":false,"listChanged":false}},"serverInfo":{"name":"rosm",...}}}
-> {"jsonrpc":"2.0","method":"notifications/initialized"}
-> {"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"state","arguments":{}}}
<- {"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"{\"api\":1,...}"}],"isError":false}}
```

## Example session

Ten lines against `rosm-gui --mcp map.osm`, in the MCP argument style (the same
parameters work as HTTP JSON bodies):

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"demo","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"state","arguments":{}}}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"edit","arguments":{"ops":[{"op":"add_node","lat":52.5,"lon":13.4,"tags":{"amenity":"bench"},"as":"b"}]}}}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"edit","arguments":{"ops":[{"op":"add_way","nodes":[{"lat":52.51,"lon":13.41},{"lat":52.51,"lon":13.411},{"lat":52.511,"lon":13.411},{"lat":52.51,"lon":13.41}],"tags":{"building":"yes"},"select":true}]}}}
{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"view","arguments":{"selection":true}}}
{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"screenshot","arguments":{"width":800,"height":600}}}
{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"save","arguments":{"path":"/data/map.osm"}}}
{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"undo","arguments":{}}}
{"jsonrpc":"2.0","id":9,"method":"shutdown","params":{}}
```

Line 4 edits a node, line 5 adds a building and selects it, line 6 frames it,
line 7 renders it to an image, line 8 saves, line 9 undoes the building, line 10
shuts down. `rust/gui/examples/agent_api.py` runs the same steps over HTTP.

## Security model

- **Loopback only.** The HTTP listener binds `127.0.0.1`; there is no option to
  bind a public interface. MCP has no socket at all.
- **Token on every route.** The HTTP API requires
  `Authorization: Bearer <token>` (or `Token <token>`) before it looks at the
  method, so an unauthenticated caller learns nothing. The token is chosen on
  the command line; there is no default.
- **Why a token instead of the remote-control permission dialog.** Remote
  control asks a person to allow each feature, which defeats an unattended
  agent. The agent API is off unless the user starts it with an explicit token,
  and the token is the boundary; the existing remote-control endpoint keeps its
  dialog unchanged.
- **Bounded requests.** A JSON body is capped at 1 MiB and needs a
  `Content-Length`; chunked bodies are refused. Request headers are capped at
  16 KiB.
- **Path rules.** `open` rejects `..` components, resolves the path and requires
  a regular file. `save` writes only a file this session opened, or a path whose
  resolved parent is under `--allow-write-dir`. A symlinked parent cannot
  escape the write directory because the parent is canonicalized before the
  check.
- **No network from edits.** `edit` never uploads or downloads; `imagery` only
  records URLs and never fetches them. Saving and opening touch the filesystem
  under the rules above.

## Limits and errors at a glance

| Limit | Value |
| --- | --- |
| ops per `edit` | 4,096 |
| `add_way` node entries | 2,000 |
| refs per `edit` | 32 (64-byte names) |
| membership/delete ops | 64 (255-byte roles) |
| tags per op | 255 (255-byte keys and values) |
| objects page | 1,000 default, 10,000 max |
| event log | 1,024 events |
| event long-poll | 30 s |
| HTTP body | 1 MiB |
| screenshot side | 4,096 px |
| imagery URL | 2,048 bytes |
