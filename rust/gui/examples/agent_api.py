#!/usr/bin/env python3
"""Drive the ROSM agent HTTP API: read state, edit a node, add a building,
frame it, validate, save, undo and read the change events.

Start a server first, for example:

    rosm-gui --agent-http 8112 --token secret --allow-write-dir /tmp/rosm-agent map.osm
    python3 rust/gui/examples/agent_api.py --port 8112 --token secret --write-dir /tmp/rosm-agent

Only the Python standard library is used. `--screenshot out.png` asks the
server to render the map too (rosm-gui's renderer needs a working GPU).
"""

import argparse
import json
import os
import sys
import urllib.error
import urllib.request


class Api:
    def __init__(self, port, token):
        self.base = f"http://127.0.0.1:{port}/api/v1"
        self.token = token

    def call(self, method, params=None, method_verb="POST"):
        url = f"{self.base}/{method}"
        data = None
        headers = {"Authorization": f"Bearer {self.token}"}
        if method_verb == "POST":
            data = json.dumps(params or {}).encode()
            headers["Content-Type"] = "application/json"
        elif params:
            query = "&".join(f"{key}={value}" for key, value in params.items())
            url = f"{url}?{query}"
        request = urllib.request.Request(url, data=data, headers=headers, method=method_verb)
        try:
            with urllib.request.urlopen(request, timeout=60) as response:
                return json.load(response)
        except urllib.error.HTTPError as error:
            body = error.read().decode()
            raise SystemExit(f"{method}: HTTP {error.code}: {body}") from None


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--port", type=int, default=8112)
    parser.add_argument("--token", required=True)
    parser.add_argument("--write-dir", required=True,
                        help="a directory the server allows saving under")
    parser.add_argument("--screenshot", help="also save a PNG here")
    args = parser.parse_args()

    api = Api(args.port, args.token)
    steps = []

    state = api.call("state", method_verb="GET")["result"]
    steps.append(("state", {"revision": state["revision"], "layers": len(state["layers"])}))

    node = api.call("edit", {"ops": [
        {"op": "add_node", "lat": 52.5, "lon": 13.4,
         "tags": {"amenity": "bench"}, "as": "bench"}
    ]})["result"]
    steps.append(("edit add_node", {"nodes_added": node["nodes_added"]}))

    building = api.call("edit", {"ops": [
        {"op": "add_way",
         "nodes": [{"lat": 52.51, "lon": 13.41}, {"lat": 52.51, "lon": 13.411},
                   {"lat": 52.511, "lon": 13.411}, {"lat": 52.51, "lon": 13.41}],
         "tags": {"building": "yes"}, "select": True}
    ]})["result"]
    steps.append(("edit add_way", {"ways_added": building["ways_added"]}))

    selected = api.call("objects", {"selection": "true", "limit": 10},
                        method_verb="GET")["result"]
    steps.append(("objects selection", {"total": selected["total"]}))

    view = api.call("view", {"selection": True})["result"]["view"]
    steps.append(("view selection", {"center": view["center"], "zoom": round(view["zoom"], 2)}))

    findings = api.call("validate")["result"]
    steps.append(("validate", {"total": findings["total"], "by_severity": findings["by_severity"]}))

    target = os.path.join(args.write_dir, "agent-example.osm")
    saved = api.call("save", {"path": target})["result"]
    steps.append(("save", {"path": saved["path"], "bytes": saved["bytes"]}))

    undo = api.call("undo")["result"]
    steps.append(("undo", {"changed": undo["changed"], "can_redo": undo["can_redo"]}))

    events = api.call("events", {"since": 0, "limit": 10}, method_verb="GET")["result"]
    steps.append(("events", {"events": [event["kind"] for event in events["events"]]}))

    if args.screenshot:
        shot = api.call("screenshot", {"width": 800, "height": 600})["result"]
        import base64
        with open(args.screenshot, "wb") as out:
            out.write(base64.b64decode(shot["png_base64"]))
        steps.append(("screenshot", {"path": args.screenshot, "bytes": shot["bytes"]}))

    for name, value in steps:
        print(f"{name}: {json.dumps(value, sort_keys=True)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
