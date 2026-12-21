# Feather — Decisions

- State files and alerting live in repo root; `.events.*` and `.feather-*.sock` are gitignored.
- `WEBHOOK_URL` is read from the environment only; never written to repo files.
- Tasks A and B are open; previous `[done]` markers were false and corrected.
- Baseline builds clean with zero crate dependencies; keep it that way.
