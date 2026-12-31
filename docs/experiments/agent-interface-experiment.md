# Code Index Paired Savings Experiment Report

- **V1 Pass Rule Evaluated:** `false`
- **Notice:** V1 pass rule has NOT been evaluated until the real 3-repo 24-task set with pinned commits and production runtimes exists (this run demonstrates harness behavior only). / V1 通過規則尚未評估：在真實 3 儲存庫 24 任務集與正式執行環境到位前，本次僅驗證實驗框架行為。
- **Controls:** runtime=`offline-smoke`, model=`smoke-local-v1`, effort=`medium`, space_image=`wefton-smoke-fixture:1`, tasks=8, trials_per_task=5

| Scope | Kind | Pairs | A Med Tok | B Med Tok | Tok Saved % | A Med Wall ms | B Med Wall ms | Wall Ratio | A Pass % | B Pass % |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| loc-1 | localization | 5 | 18892 | 242 | 98.7% | 1.0 | 107.0 | 107.00x | 100.0% | 100.0% |
| loc-2 | localization | 5 | 6720 | 279 | 95.8% | 1.0 | 265.0 | 265.00x | 100.0% | 100.0% |
| imp-1 | impact | 5 | 6720 | 279 | 95.8% | 1.0 | 107.0 | 107.00x | 100.0% | 100.0% |
| imp-2 | impact | 5 | 13269 | 311 | 97.7% | 1.0 | 129.0 | 129.00x | 100.0% | 100.0% |
| xsrc-1 | cross_source | 5 | 6720 | 279 | 95.8% | 1.0 | 283.0 | 283.00x | 100.0% | 100.0% |
| xsrc-2 | cross_source | 5 | 13269 | 311 | 97.7% | 1.0 | 207.0 | 207.00x | 100.0% | 100.0% |
| edit-1 | edit | 5 | 13269 | 311 | 97.7% | 1.0 | 208.0 | 208.00x | 100.0% | 100.0% |
| edit-2 | edit | 5 | 18892 | 242 | 98.7% | 1.0 | 203.0 | 203.00x | 100.0% | 100.0% |
| **OVERALL** | all | 40 | 13269 | 279 | 97.9% | 1.0 | 183.0 | 183.00x | 100.0% | 100.0% |

## Spec §9 Pass Rules

| Rule | Status | Observed | Threshold | Detail |
|---|---|---|---|---|
| rule_1_median_token_reduction | PASS | 97.90% | >= 20.00% | A median=13269 tok, B median=279 tok |
| rule_2_no_pass_rate_regression | PASS | A=100.0%, B=100.0% (delta=+0.0%) | drop <= 0.0% | runs A=40, B=40 |
| rule_3_no_wall_time_regression | FAIL | 183.000x | <= 1.05x | A median=1.0ms, B median=183.0ms |
| rule_4_paired_sample_and_alternation | PASS | min_pairs=5, A-first=24, B-first=16 | n >= 5 paired alternating trials per task | all tasks satisfied n>=5, matched controls, and even/odd alternation |
| interface_backend_value_c_vs_a | PASS | tool ratio=0.03, token ratio=0.02, worst task token ratio=0.04 | tool <= 0.70, tokens <= 0.80, no task > 1.50 | A median tool calls=30, C median tool calls=1 |
| interface_advantage_c_vs_b | FAIL | pass B=100.0%, C=100.0%; wrong B=0.0, C=0.0; tokens B=279, C=279 | pass C >= B, wrong C <= 0.50*B, tokens C <= 0.95*B or fewer turns | error calls B=0.0, C=0.0 |

Overall harness rules passed: `false` (V1 pass rule evaluated: `false`)
