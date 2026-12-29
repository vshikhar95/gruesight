# Research: analysis method for the next experiment (wayfinder ticket #3)

Research by a Sonnet subagent, 2026-11-29. The simulation script is `research/analysis-method-sim.py`; run it with `uv run --with numpy --with scipy --with statsmodels python research/analysis-method-sim.py 1000`. The orchestrator wrote this file from the subagent's returned text, because the harness doesn't let subagents write report files.

## Diagnosis of sdlpop-memory-1

- `shift_ci` in `scripts/stage_c/study_analyze.py` inverts an additive-shift permutation test. More than half the readers had exactly 0 deaths. An additive shift moves those zeros off 0, some to impossible negative rates, so the model is wrong. That's why the test (p 0.115) and the CI (delta -0.51..-0.15) answer different questions. Prereg §7 item 1 already says the CI "assumes a pure-shift model".
- **Fix 1:** put the CI on a multiplicative scale, a **rate ratio**. Under a multiplicative effect zeros stay at zero, so zero ties stop mattering. Keep Cliff's delta as a descriptive effect size only.
- **Fix 2:** use the chain as the unit, not the reader. The "weak null" world in `docs/study-gates.md` already predicts that a reader-level test over-rejects.

## Toy simulation (assumed parameters, not the real data; 1,000 simulations per world)

**Setup:**
- notebook arm: 6 chains of 4 readers each;
- no-notes arm: 24 independent readers, grouped into random pseudo-chains of 4 where a method needs clusters;
- 30-40 steps per run, a base rate of 0.02 deaths per step (about 0.7 deaths per run);
- gamma reader frailty, and a log-normal chain effect with SD tau on the notebook arm only;
- effect world: rate ratio 0.5. This is not mapped to Cliff delta -0.4, so the power figures aren't comparable to the prereg's 0.67.

Rejection rate at nominal 0.05:

| method | sharp null | weak null tau .5 | weak null tau 1 | RR .5 tau 0 | RR .5 tau .5 | RR .5 tau 1 |
|---|---|---|---|---|---|---|
| reader-level Mann-Whitney (asymptotic stand-in) | .053 | .069 | .131 | .278 | .294 | .406 |
| chain-mean exact permutation (6 v 6, 924 splits) | .054 | .062 | .084 | .253 | .262 | .308 |
| chain pooled-ratio exact permutation | .051 | .065 | .086 | .260 | .266 | .310 |
| Poisson + offset, cluster-robust SE, t(G-1) | .054 | .073 | .099 | .262 | .279 | .282 |
| same, normal z | .078 | .106 | .138 | .357 | .354 | .350 |
| Poisson + offset, reader-level HC1 | .053 | .091 | .178 | .325 | .355 | .406 |
| cluster bootstrap percentile CI (499 reps) | .109 | .121 | .161 | .401 | .398 | .374 |

Not simulated: hurdle and zero-inflated models, bias-reduced GEE, CR2, the wild bootstrap, Welch on chain means.

**Take-aways:**
1. Reader-level inflation grows with the chain SD: 13% at tau 1.
2. Chain permutation is the best calibrated, but not exact: 8-9% at tau 1. Only the notebook arm has chain variance, so the chain means have unequal variances (the Behrens-Fisher problem), and permutation needs exchangeability.
3. A percentile cluster bootstrap at 6 clusters per arm is liberal even under the sharp null (11%), consistent with Cameron, Gelbach and Miller (2008).
4. Cluster-robust z is liberal. t(G-1) is much closer to nominal.
5. Power is about 25-30% for every method at RR 0.5 with about 0.7 expected deaths per reader. The limit is the sparse counts and small exposure, not the choice of test. The apparent power edge of the reader-level and bootstrap rows is mostly inflated size.
6. A pseudo-cluster structure that doesn't match the true clustering wasn't simulated. Pseudo-clusters only protect you if the no-notes arm really has no chain structure.

## Ranked shortlist

1. **Chain-level exact permutation on chain rates.** Use pooled deaths over pooled steps per chain, with the no-notes arm as 6 pseudo-chains of 4. Get the CI by inverting the test with arm A's chain rates divided by theta: multiplicative, so zeros are preserved. It's exact under exchangeability (Gail et al. 1996; Small, Ten Have, Rosenbaum 2008). About 20 lines with `itertools` plus numpy, or `scipy.stats.permutation_test`, and no new dependency.
   - The minimum p is 2/924, and the p-values and CI ends are coarse and conservative.
   - Chain rates are noisy: about 3 deaths per 140 steps.
   - It weights chains equally.
   - It is still mildly liberal when only one arm has chain variance.
2. **Poisson or quasi-Poisson GLM, or GEE, with a log(steps) offset and cluster-robust variance with t(G-1).** Ideally use CR2 plus Satterthwaite df (Bell & McCaffrey 2002; Pustejovsky & Tipton 2018), or a bias-reduced GEE (Mancl & DeRouen 2001). One model gives the rate ratio, CI and p, and it uses exposure well. In statsmodels: `GLM(..., family=Poisson(), offset=np.log(steps)).fit(cov_type='cluster', cov_kwds={'groups': g}, use_t=True)`.
   - `GEE` takes an offset and has a bias-reduced covariance, but its docs say nothing about few clusters.
   - CR2/Satterthwaite isn't in statsmodels. It's in R's `clubSandwich`, and no Python port was found.
   - Li & Redden (2015) suggest bias-corrected sandwiches still want roughly 10 or more clusters, so expect some residual liberality at 6.
   - A score-based wild cluster bootstrap for GLMs (Kline & Santos 2012) has no Python implementation that could be verified. `wildboottest` is OLS only and gives p-values only.
3. **Welch t or Mann-Whitney on the 6 v 6 chain-mean rates** (Donner & Klar 2000's summary-statistic approach). Welch handles the unequal variances, and it needs only scipy.
   - Its CI is on rate differences, back on the additive scale. A log transform needs a zero fix.
   - The data are small, skewed and discrete, and this wasn't simulated.
4. **A negative-binomial or Poisson GLMM with an offset and a chain random intercept.**
   - Variance components from 6 groups are poorly estimated, and Wald/LRT inference is liberal at this size (Bolker et al. 2009).
   - Python has no frequentist GLMM. statsmodels only has `PoissonBayesMixedGLM` and `BinomialBayesMixedGLM`, and their docs show no offset argument. The real implementations are in R (`glmer.nb`, glmmTMB).
   - Not recommended as the primary.
5. **Hurdle and zero-inflated models** (Mullahy 1986; Lambert 1992).
   - Warton (2005): many zeros usually mean overdispersion, not a structural-zero group, and 13 of 24 zeros at about 0.7 deaths per run looks like that. Not tested on the real data.
   - Two sub-models burn parameters at n=24 and give no single rate ratio or primary p.
   - statsmodels has `ZeroInflatedPoisson`, `ZeroInflatedNegativeBinomialP` and `HurdleCountModel` (0.14 and later, with offset/exposure support), but no cluster handling.
   - Descriptive use only.
6. **A cluster (pairs) bootstrap of the rate ratio.**
   - The worst calibrated of the methods tested: 11-16% under the null.
   - With 6 chains per arm, many resamples have a whole arm at zero.
   - At small G the literature recommends a wild bootstrap-t with 6-point weights instead (Webb 2014; MacKinnon & Webb 2017).
   - `scipy.stats.bootstrap` isn't cluster-aware.
   - Not recommended.

## The no-notes arm and pseudo-clusters

- The no-notes arm has no chains, so its readers are independent. In a per-reader cluster-robust GLM, treat each no-notes reader as its own singleton cluster.
- For chain-level tests, split the no-notes readers into 6 random groups of 4 so each side has 6 units. The p-value then depends on the draw, so either pre-register the seed or average over many partitions and report the spread.
- A pseudo-chain mean has less variance than a real chain mean when the real chain shares a notebook. Use Welch or cluster-robust t, or accept a size of about 8-9%.
- An untested design idea for the architect: give the no-notes arm "pseudo-notebooks" (blank notebooks produced by the same writer pipeline) so the shared variance enters both arms. That costs extra runs, so it's a design decision.

## Open points for the architect ticket

- The chain SD (tau) is unknown and drives everything. A simulation calibrated on the real ledger (per-chain delta ranged from -0.67 to +0.18) would beat this toy.
- Power is limited by exposure (steps per reader) and the number of chains. Neither lever was quantified.
- Moving the primary CI to a rate ratio means restating the "smallest effect of interest", currently delta -0.4, on that scale.
- CR2 plus Satterthwaite would have to be hand-written in Python.

## Sources

**Checked against the docs this session:**
- statsmodels `HurdleCountModel`, `PoissonBayesMixedGLM`, `GEE`;
- the `wildboottest` README.

**From memory, unverified; check before quoting in a prereg:**
- Cameron, Gelbach & Miller 2008; Cameron & Miller 2015;
- Pustejovsky & Tipton 2018; Bell & McCaffrey 2002;
- Mancl & DeRouen 2001; Kauermann & Carroll 2001; Li & Redden 2015;
- Webb 2014; MacKinnon & Webb 2017; Kline & Santos 2012;
- Gail et al. 1996; Small, Ten Have & Rosenbaum 2008; Donner & Klar 2000;
- Lambert 1992; Mullahy 1986; Warton 2005;
- Bolker et al. 2009; Brooks et al. 2017.
