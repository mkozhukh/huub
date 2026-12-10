# Huub JSON interface

This crate solves a [FlatZinc JSON](https://docs.minizinc.dev/en/stable/json-format.html) instance with Huub and returns the outcome as a JSON document.
It is the interface of the `huub-wasm` WebAssembly module, and can be used natively to get exactly the same results without WebAssembly.

- `solve(input, &options)` returns the result as a `serde_json::Value`.
- `solve_json(input, options_json)` takes the options as JSON and returns the serialized result. This is what the WebAssembly module calls.

Errors never panic or return `Err`: they are reported as a result with the status `"error"`.

## Options

As JSON, the options are an object; every field is optional, and unknown fields are rejected.

| Field | Default | Description |
| --- | --- | --- |
| `timeLimitMs` | no limit | Wall-clock limit of the whole call in milliseconds, from parsing the instance to the end of the search. `0` and `null` mean no limit. |
| `statistics` | `false` | Adds a `statistics` object to the result. |

## Result format

```json
{
  "status": "complete",
  "solutions": [{ "a": true, "x": 2 }],
  "objective": 2,
  "core": ["a", "x < 2"]
}
```

- `status` is one of the following:
  - `"satisfied"`: a solution was found, but the search was not exhausted.
  - `"complete"`: the search was exhausted, so the last solution of an optimization problem is optimal.
  - `"unsatisfiable"`: the instance has no solution.
  - `"unknown"`: the time limit was reached before any of the above was established.
  - `"error"`: the instance could not be solved; `message` describes why, and no other fields are present.
- `solutions` lists the solutions in the order in which they were found.
  For a satisfaction problem this is the first solution found; for an optimization problem it is every improving solution, so the last one is the best.
  Each solution maps the names in the instance's `output` list to their values, using JSON booleans and numbers, arrays for output arrays, and `{ "set": [[min, max], ...] }` for set literals.
  Note that JavaScript's `JSON.parse` cannot represent integers outside ±2<sup>53</sup> exactly.
- `objective` is the objective value of the best solution, and is only present for optimization problems with a solution.
- `core` is only present when the instance uses `huub_assume` constraints, and the solver either proved the instance unsatisfiable or proved a solution optimal.
  It lists the assumptions responsible, followed by the objective bound when a solution was proven optimal, in the same form as the `%%%mzn-core` line of the `huub` command-line interface.
- `statistics` is only present when the `statistics` option is set. It uses the names of the `huub` command-line interface's statistics:
  - after lowering the instance: `boolDecisions`, `intDecisions`, `propagators`, `extractedViews` and `initTime` (seconds, including parsing);
  - after the search: `solveTime` (seconds), `failures`, `restarts`, `peakDepth`, `cpPropagatorCalls`, `satSearchDirectives`, `userSearchDirectives`, `eagerLiterals` and `lazyLiterals`.

  When lowering already proves the instance unsatisfiable, only `initTime` is present.
