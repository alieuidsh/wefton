# Choose API providers and ceilings

Person on the host. Never put a key in an argument. First choose Pi in setup to allow per-token billing and enable `routing.allow_api_key_models` in the project. Check and remove need a key stored by set. Add the route first before changing its limits or removing a provider.
- `wefton api-route list` — Inspect providers. Skip for login status.
- `wefton api-route set --provider groq --actor human:you` — Configure directly on the host. Avoid sharing the prompt.
- `wefton api-route check --provider groq --project demo --actor human:you` — Test with small requests. Skip unless traffic is approved.
- `wefton api-route route-add --route fast --provider groq --project demo --actor human:you` — Add a provider once. Avoid duplicate entries.
- `wefton api-route route-order --route fast --provider groq --position 1 --project demo --actor human:you` — Move an existing provider. Skip for a new one.
- `wefton api-route route-limits --route fast --day-tokens 100000 --turn-tokens 20000 --project demo --actor human:you` — Cap spending. Never raise limits without approval.
- `wefton api-route route-remove --route fast --provider groq --project demo --actor human:you` — Detach from one route. Avoid removing shared settings.
- `wefton api-route remove --provider groq --project demo --actor human:you` — Remove an unused provider and its key. Check dependencies first.

More topics for `wefton guide` — [The allowance is ending](budget.md).
