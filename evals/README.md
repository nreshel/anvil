# Evals

Small coding tasks that measure Anvil end to end: with a real model, from the task to a
judged result. `anvil eval` runs them and records the success rate, steps, tokens and
time; from Milestone 8 on, every change is judged by these numbers (LEARNING.md).

Each task is a folder in `tasks/`:

| File | What it is |
|------|------------|
| `task.toml` | The prompt, the agent's `verify` command, the `check` that judges the result, and more (below) |
| `repo/` | The project the agent starts with. Copied to a temporary folder for every run |
| `hidden/` | Copied in after the agent is done, before the check: tests the agent never saw |
| `solution/` | A reference solution, copied over `repo/` by `anvil eval --self-test` |

`task.toml`:

```toml
prompt = "cargo test fails. Find the bug and fix it. Don't change the tests."
verify = "cargo test --quiet"     # the agent's check after each edit (optional)
check = "cargo test --quiet"      # exit 0 = success; runs in [tools] shell (bash)
unchanged = ["tests/ranges.rs"]   # must be byte-for-byte the same at the end
answer_contains = ["28"]          # must appear in the done summary (questions)
allow = ["python3"]               # more commands that run without asking
max_steps = 15                    # instead of [agent] max_steps
```

A task succeeds when the check passes, the `unchanged` files are unchanged, and the
summary has every `answer_contains`. Commands outside `[agent] allowed_commands`, `allow`
and `verify` are refused, as if you'd said no, and questions to the user get no answer:
the model has to work alone.

```powershell
cargo run -p anvil-cli -- eval --self-test        # no model: each task fails as given, passes solved
cargo run -p anvil-cli -- eval                    # every task once
cargo run -p anvil-cli -- eval --runs 3 fix-off-by-one rename-function
cargo run -p anvil-cli -- eval --baseline evals\results\<file>.json
```

Results go to `results/` as JSON, one file per `anvil eval`, saved after every run (an
interrupted eval keeps what it measured). `--keep` leaves each run's folder in the temp
folder to look at; `anvil -vv eval ...` logs every prompt and reply in full.
