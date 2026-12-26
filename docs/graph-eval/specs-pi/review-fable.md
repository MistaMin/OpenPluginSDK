# Reviewer: Fable (high effort)

Repo (read-only): /Volumes/Developer 2/Dependencies/OpenPluginSDK
Graphs (six, built by other agents): /Volumes/Developer 2/Dependencies/OpenPluginSDK-targets/graph-eval/graphs-pi/
  graph-core.json, graph-dsp.json, graph-dri.json, graph-targets-host.json, graph-testing-port.json, graph-examples.json
Output folder: /Volumes/Developer 2/Dependencies/OpenPluginSDK-targets/graph-eval/reviews-pi/

Work in two parts, in this order.

## Part A: understanding test (graphs only)

Answer these three questions using ONLY the six graph JSON files. Do NOT open any .rs file, docs or other repo files in this part.

Q1. Which crate defines the `Plugin` trait, and what file and line is it at?
Q2. Which macro exports a CLAP plugin, and which crate defines it?
Q3. What is the only direct crate dependency of `openplugin-host`?

Write the answers to:
  /Volumes/Developer 2/Dependencies/OpenPluginSDK-targets/graph-eval/reviews-pi/fable-answers.md
Format: one section per question, with the answer, the node ids or edges you used, and "from graph only". Keep it short.

## Part B: check each graph against source

For each of the six graphs:
- Confirm the JSON parses and every edge endpoint is a node id.
- Sample 20 nodes and 20 edges at random. For each, open the source file and check the file path, line, and the relation.
- Count: nodes checked, nodes correct, edges checked, edges correct, and list each error with its id.

Write one file per graph to:
  /Volumes/Developer 2/Dependencies/OpenPluginSDK-targets/graph-eval/reviews-pi/fable-<slice>.md
(slice = core, dsp, dri, targets-host, testing-port, examples)
Each file ends with a summary line: `precision nodes X/Y, edges X/Y, parse ok|fail, dangling endpoints N`.

Rules: do not modify any graph or any repo file. Do not run git commands that change state. Do not commit.

When both parts are done, reply with one line: the answers file path, and the six review file paths.
