import numpy as np, warnings, itertools, sys
import statsmodels.api as sm
from scipy import stats
warnings.filterwarnings("ignore")
rng = np.random.default_rng(1)
G = 6; K = 4
cl = np.repeat(np.arange(G), K)


def gen(rr, tau, none_clustered=False):
    base = 0.02

    def arm(mult, ch_tau):
        ce = np.repeat(rng.normal(0, ch_tau, G), K) if ch_tau > 0 else np.zeros(G * K)
        steps = rng.integers(30, 41, G * K)
        fr = rng.gamma(2, 0.5, G * K)  # reader frailty -> overdispersion
        d = rng.poisson(base * mult * np.exp(ce - ch_tau ** 2 / 2) * fr * steps)
        return d, steps
    dA, sA = arm(rr, tau); dB, sB = arm(1.0, tau if none_clustered else 0)
    return dA, sA, dB, sB


combos = np.array(list(itertools.combinations(range(2 * G), G)))


def exact_perm(v):
    s = v[combos].mean(1) - (v.sum() - v[combos].sum(1)) / G
    obs = v[:G].mean() - v[G:].mean()
    return (np.abs(s) >= abs(obs) - 1e-12).mean()


def methods(dA, sA, dB, sB):
    out = {}
    rA = dA / sA; rB = dB / sB
    out['reader_MW(asymptotic)'] = stats.mannwhitneyu(rA, rB, method='asymptotic').pvalue
    pc = rng.permutation(G * K).reshape(G, K)  # pseudo-chains for none arm
    pcid = np.empty(G * K, int)
    for g in range(G): pcid[pc[g]] = g
    cmA = np.array([rA[cl == g].mean() for g in range(G)]); cmB = np.array([rB[pc[g]].mean() for g in range(G)])
    out['chain_mean_exact_perm'] = exact_perm(np.r_[cmA, cmB])
    crA = np.array([dA[cl == g].sum() / sA[cl == g].sum() for g in range(G)])
    crB = np.array([dB[pc[g]].sum() / sB[pc[g]].sum() for g in range(G)])
    out['chain_ratio_exact_perm'] = exact_perm(np.r_[crA, crB])
    y = np.r_[dA, dB]; X = sm.add_constant(np.r_[np.ones(G * K), np.zeros(G * K)]); off = np.log(np.r_[sA, sB])
    grp = np.r_[cl, G + pcid]
    try:
        f = sm.GLM(y, X, family=sm.families.Poisson(), offset=off)
        m = f.fit(cov_type='cluster', cov_kwds={'groups': grp}, use_t=True)
        out['poisson_cluster_robust_t'] = m.pvalues[1]
        z = m.params[1] / m.bse[1]; out['poisson_cluster_robust_z'] = 2 * stats.norm.sf(abs(z))
        out['poisson_reader_robust_HC1'] = f.fit(cov_type='HC1').pvalues[1]
    except Exception:
        pass
    bs = []
    for _ in range(499):
        a = rng.integers(0, G, G); b = rng.integers(0, G, G)
        ra = sum(dA[cl == g].sum() for g in a) / sum(sA[cl == g].sum() for g in a)
        rb = sum(dB[pc[g]].sum() for g in b) / sum(sB[pc[g]].sum() for g in b)
        if ra > 0 and rb > 0: bs.append(np.log(ra / rb))
    lo, hi = np.percentile(bs, [2.5, 97.5]) if len(bs) > 400 else (-9, 9)
    out['cluster_boot_pct_CI'] = 0.0 if (lo > 0 or hi < 0) else 1.0
    return out


N = int(sys.argv[1])
worlds = {'weak null (tau 1.0 notebook arm only)': (1, 1.0, False),
          'weak null (tau 1.0 both arms)': (1, 1.0, True),
          'effect RR 0.5 (tau 1.0 notebook arm)': (.5, 1.0, False)} if len(sys.argv) > 2 else {'sharp null (tau 0)': (1, 0, False),
          'weak null (tau .5 notebook arm only)': (1, .5, False),
          'weak null (tau .5 both arms)': (1, .5, True),
          'effect RR 0.5 (tau .5 notebook arm)': (.5, .5, False),
          'effect RR 0.5 (tau 0)': (.5, 0, False)}
for w, (rr, t, nc) in worlds.items():
    res = {}
    for _ in range(N):
        for k, v in methods(*gen(rr, t, nc)).items(): res.setdefault(k, []).append(v)
    print(w, ' rejection rate at 0.05, sims', N)
    for k, v in res.items(): print('   %-28s %.3f (n=%d)' % (k, np.mean(np.array(v) < 0.05), len(v)))
