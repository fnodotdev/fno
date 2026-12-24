# Provider environment overrides

Set environment variables for one Claude route under `model_routing.providers.<name>.extra_env`. Provider values override built-in route defaults and `model_routing.extra_env`. Other providers keep their own defaults.

```toml
[model_routing.providers.local]
api_key_env = "LOCAL_MODEL_KEY"

[model_routing.providers.local.anthropic]
base_url = "http://localhost:8000"

[model_routing.providers.local.extra_env]
CLAUDE_CODE_AUTO_COMPACT_WINDOW = "262144"
CLAUDE_AUTOCOMPACT_PCT_OVERRIDE = "85"
CLAUDE_CODE_MAX_CONTEXT_TOKENS = "262144"
```

Use the name of your configured provider in place of `local`. These settings request a 262,144-token window with an 85 percent compaction trigger. The server must support that context size. A zai route without its own overrides keeps the 200,000-token window and 75 percent trigger.
