# Graph builder set: glm

Build each graph below in order. Each is a separate JSON file in the format and under the rules given in its section. When all are written and parse, reply with one line listing each file with its node and edge counts.

---

Repo (read-only): /Volumes/Developer 2/Dependencies/OpenPluginSDK
Slice: crates/openplugin-core

Task: build a knowledge graph of this slice as one JSON file:
  /Volumes/Developer 2/Dependencies/OpenPluginSDK-targets/graph-eval/graphs-pi/graph-core.json

Format (exactly this shape):
{
  "slice": "core",
  "nodes": [ {"id": "<crate>::<module path>::<Name>", "kind": "crate|module|struct|enum|trait|fn|macro|const|type", "file": "<repo-relative path>", "line": <int>} ],
  "edges": [ {"from": "<node id>", "to": "<node id>", "rel": "defines|implements|uses|reexports|depends_on"} ],
  "stats": {"nodes": <int>, "edges": <int>}
}

Rules:
- Use only facts you read in the source. Do not guess. Line numbers must be the real line of the item.
- Every edge endpoint must be a node id in "nodes" (add the node if needed).
- Cover public items fully. Include the important private types only if they connect public items.
- Cap: at most 400 nodes and 1200 edges. Prefer the public API and the key types.
- Read files with your file tools. Do not modify any file in the repo. Do not run git commands that change state. Do not commit.
- When the JSON file is written and parses, reply with one line: the file path, node count, edge count.

---

Repo (read-only): /Volumes/Developer 2/Dependencies/OpenPluginSDK
Slice: crates/openplugin-testing, crates/openplugin-port, crates/openplugin

Task: build a knowledge graph of this slice as one JSON file:
  /Volumes/Developer 2/Dependencies/OpenPluginSDK-targets/graph-eval/graphs-pi/graph-testing-port.json

Format (exactly this shape):
{
  "slice": "testing-port",
  "nodes": [ {"id": "<crate>::<module path>::<Name>", "kind": "crate|module|struct|enum|trait|fn|macro|const|type", "file": "<repo-relative path>", "line": <int>} ],
  "edges": [ {"from": "<node id>", "to": "<node id>", "rel": "defines|implements|uses|reexports|depends_on"} ],
  "stats": {"nodes": <int>, "edges": <int>}
}

Rules:
- Use only facts you read in the source. Do not guess. Line numbers must be the real line of the item.
- Every edge endpoint must be a node id in "nodes" (add the node if needed).
- Cover public items fully. Include the important private types only if they connect public items.
- Cap: at most 400 nodes and 1200 edges. Prefer the public API and the key types.
- Read files with your file tools. Do not modify any file in the repo. Do not run git commands that change state. Do not commit.
- When the JSON file is written and parses, reply with one line: the file path, node count, edge count.
