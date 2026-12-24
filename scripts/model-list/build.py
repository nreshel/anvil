"""Makes models.json: the models Anvil's setup can offer, and how good each one is.

    python scripts/model-list/build.py models.json

A GitHub job runs this every day (.github/workflows/model-list.yml). It needs
nothing but Python, and no account: everything it reads is public.

1. Hugging Face says which models the known labs published, which of them have
   GGUF files from a publisher we trust, and each file's size and SHA-256.
2. Arena, where people vote for the better of two answers, says how good the
   models are: with its style control, so that a longer answer with more
   headings doesn't win votes by that alone. It ranks few small models, so the
   standard test results on Hugging Face's model pages fill that gap, the
   newest tests among them: maths contests held after the models were made
   (AIME and HMMT 2026) can't have been learned by heart.
3. Every source has its own scale. Each is fitted to the one of Arena's main
   board with the models both of them rank, and a source that agrees less with
   it counts for less. So does a rating with few votes yet: Arena says how sure
   it is, and an unsure rating is weighed against what the model's page claims.
   The results on the model pages mostly come from the model's own maker, so
   they're also held against what models of that size and age usually manage.

LiveBench was tried too. Its results may be reused, but on 2026-12-10 it agreed
too little with Arena (0.15 of 1) and had four models that fit a home computer.
On 2026-12-16 these were looked at and left out: Aider's and SWE-bench's own
leaderboards (last results in October 2025 and February 2026, no model that fits
a home computer), SWE-Arena (23 models, too few votes to tell them apart) and
Artificial Analysis (its terms don't allow reusing its results).

How a model fits a computer isn't decided here: Anvil does that, on the
computer. Nothing about anyone's computer is sent anywhere.
"""

import datetime
import json
import math
import pathlib
import re
import statistics
import struct
import sys
import time
import urllib.error
import urllib.request
from typing import NamedTuple

HUB = "https://huggingface.co"
ARENA = "lmarena-ai/leaderboard-dataset"

# Who may supply the files, the first choice first. Anvil has the same list
# (first_run/list.rs) and refuses anyone else, whatever this script writes.
PUBLISHERS = ["unsloth", "ggml-org", "bartowski"]

# Who may have made the model. A trending list is no guide: on 2026-12-10 a
# third of it was other people's "uncensored" copies.
LABS = [
    "Qwen", "google", "openai", "thinkingmachines", "mistralai", "ibm-granite",
    "nvidia", "microsoft", "zai-org", "deepseek-ai", "MiniMaxAI", "meta-llama",
    "openbmb", "Nanbeige", "LiquidAI", "allenai", "HuggingFaceTB", "inclusionAI",
    "ByteDance-Seed", "XiaomiMiMo", "LGAI-EXAONE", "stepfun-ai", "IFM",
    "moonshotai", "tencent", "baidu", "CohereLabs",
]  # fmt: skip

# The kinds of model the llama.cpp that Anvil installs can run.
RUNTIMES = pathlib.Path(__file__).parents[2] / "crates/anvil-setup/src/first_run/runtimes.json"

# Licences that let anyone use the model, for work too.
LICENSES = {"apache-2.0", "mit", "openmdw-1.1", "gemma", "llama3.1", "llama3.2", "llama3.3"}

# A model this file describes must be a plain chat model: no base models, no
# helpers (draft heads, encoders), no other people's changes to it.
NOT_CHAT = re.compile(
    r"(^|[-_.])(base|pt|pretrain\w*|draft|assistant|mtp|eagle\w*|dflash|embed\w*|rerank\w*|reward|"
    r"guard\w*|safeguard|prm|math|ocr|asr|tts|audio|omni|translate\w*|medgemma|"
    r"abliterated|uncensored|heretic|research|diffusion\w*|\w+-vl|vl|image|vision|video|realtime|"
    r"transcribe|voxtral\w*|smolvlm\w*|docling|molmoweb\w*|gui|ui|mt\d*|prover|safety|ecom)([-_.]|$)",
    re.IGNORECASE,
)

# The usual compressions, the best quality first, each with the bits a weight
# takes, about. Every Anvil knows these.
QUANTS = {
    "Q8_0": 8.5, "Q6_K": 6.6, "Q5_K_M": 5.7, "Q4_K_M": 4.9, "IQ4_XS": 4.3, "Q3_K_M": 3.9, "IQ3_XXS": 3.3, "Q2_K_M": 2.9,
}  # fmt: skip
# Every kind there is, the best quality first: the ones above by their exact
# names, and all that lies between and below them. They go in a list of their
# own (`more_files`), because an older Anvil doesn't know how much quality the
# smallest ones lose, and would choose them too soon. Anvil has the same names
# (`loss` in first_run/rank.rs).
ALL_QUANTS = {
    "Q8_0": 8.5, "Q6_K_XL": 6.9, "Q6_K_L": 6.8, "Q6_K_M": 6.7, "Q6_K": 6.6, "Q6_K_S": 6.4,
    "Q5_K_XL": 5.9, "Q5_K_L": 5.8, "Q5_K_M": 5.7, "Q5_K_S": 5.5,
    "Q4_K_XL": 5.0, "Q4_K_L": 5.0, "Q4_K_M": 4.9, "MXFP4_MOE": 4.8, "Q4_K_S": 4.6, "Q4_1": 5.0,
    "Q4_0": 4.6, "IQ4_NL": 4.5, "IQ4_XS": 4.3,
    "Q3_K_XL": 4.2, "Q3_K_L": 4.1, "Q3_K_M": 3.9, "IQ3_M": 3.8, "IQ3_S": 3.5, "Q3_K_S": 3.5, "IQ3_XS": 3.4,
    "IQ3_XXS": 3.3, "Q2_K_XL": 3.1, "Q2_K_L": 3.0, "Q2_K": 2.9, "IQ2_M": 2.8, "IQ2_S": 2.6, "IQ2_XS": 2.4,
    "IQ2_XXS": 2.2, "IQ1_M": 2.0, "IQ1_S": 1.8, "TQ1_0": 1.7,
}  # fmt: skip
# The most a Mac with 192 GB can hold. Anvil skips what its computer can't.
LARGEST = 150 * 2**30
# With fewer points than this a model isn't worth anyone's time.
LEAST_POINTS = 1100
# Smaller models can't do what Anvil asks, whatever their estimate says: a 270
# or 350 million parameter one doesn't say the sky is blue, nor call a tool.
# Anvil leaves them out too (LEAST_PARAMETERS in first_run/list.rs).
LEAST_PARAMETERS = 0.5e9

# Test results on the model pages: (dataset, its task) -> our name for it.
CARD_TESTS = {
    ("Idavidrein/gpqa", "diamond"): "gpqa",
    ("TIGER-Lab/MMLU-Pro", "mmlu_pro"): "mmlu_pro",
    ("cais/hle", "hle"): "hle",
    ("SWE-bench/SWE-bench_Verified", "swe_bench_%_resolved"): "swe_bench",
    ("ScaleAI/SWE-bench_Pro", "SWE_Bench_Pro"): "swe_bench_pro",
    ("harborframework/terminal-bench-2.1", "terminalbench_2_1"): "terminal_bench",
    ("harborframework/terminal-bench-2.0", "terminalbench_2"): "terminal_bench_2_0",
    ("SWE-bench/SWE-bench_Multilingual", "swe_bench_multilingual_%_resolved"): "swe_bench_multilingual",
    ("datacurve/deep-swe", "deep_swe"): "deep_swe",
    ("hkust-nlp/Toolathlon", "toolathlon_verified"): "toolathlon",
    ("allenai/IFBench_test", "prompt_level_loose"): "ifbench",
    ("MathArena/aime_2026", "MathArena/aime_2026"): "aime_2026",
    ("MathArena/hmmt_feb_2026", "MathArena/hmmt_feb_2026"): "hmmt_2026",
}
# What a model page may say a model for talking to does. Not saying is allowed.
TALKS = {None, "text-generation", "image-text-to-text", "any-to-any"}

# Its terms don't allow copying its results, also not by way of someone else.
NOT_REUSABLE = "artificialanalysis"

# What each purpose is judged by: those who test every model themselves, the
# first one being the scale of all others, and the results on model pages.
JUDGES = {
    "chat": (["arena_text"], ["gpqa", "mmlu_pro", "hle", "ifbench", "aime_2026", "hmmt_2026"]),
    "coding": (
        ["arena_coding", "arena_webdev", "arena_agent"],
        [
            "swe_bench", "swe_bench_pro", "swe_bench_multilingual", "terminal_bench", "terminal_bench_2_0",
            "deep_swe", "toolathlon",
        ],
    ),
}  # fmt: skip
SHOWN_AS = {
    "arena_text": "Arena",
    "arena_coding": "Arena",
    "arena_webdev": "Arena",
    "arena_agent": "Arena",
    "gpqa": "GPQA",
    "mmlu_pro": "MMLU-Pro",
    "hle": "HLE",
    "swe_bench": "SWE-bench",
    "swe_bench_pro": "SWE-bench Pro",
    "terminal_bench": "Terminal-Bench",
    "terminal_bench_2_0": "Terminal-Bench",
    "swe_bench_multilingual": "SWE-bench Multilingual",
    "deep_swe": "Deep-SWE",
    "toolathlon": "Toolathlon",
    "ifbench": "IFBench",
    "aime_2026": "AIME 2026",
    "hmmt_2026": "HMMT 2026",
}
# How sure a rating with many votes is, in points: about one standard error.
# An Arena rating with fewer votes counts for less beside other sources
# (1 / (1 + (its error / SURE)^2)), and never for more.
SURE = 4.0
# Below this many models in common, a fit is luck.
ENOUGH = 8


# --- Reading from the web ---------------------------------------------------


def fetch(url, headers=None, limit=None):
    """The answer's bytes and headers. Waits and retries when a site is busy."""
    request = urllib.request.Request(url, headers={"User-Agent": "anvil-model-list", **(headers or {})})
    for attempt in range(5):
        try:
            with urllib.request.urlopen(request, timeout=60) as answer:
                return answer.read(limit), answer.headers
        except urllib.error.HTTPError as error:
            if error.code not in (429, 500, 502, 503, 504) or attempt == 4:
                raise
            time.sleep(float(error.headers.get("Retry-After") or 10 * 2**attempt))
        except (TimeoutError, urllib.error.URLError):
            if attempt == 4:
                raise
            time.sleep(5 * 2**attempt)
    raise AssertionError("unreachable")


def fetch_json(url):
    return json.loads(fetch(url)[0])


def hub_models(query, pages, sort="downloads"):
    """Hugging Face's list of models, 100 at a time, the most downloaded (or
    newest) first."""
    url = f"{HUB}/api/models?{query}&sort={sort}&direction=-1&limit=100"
    for _ in range(pages):
        body, headers = fetch(url)
        yield from json.loads(body)
        following = re.search(r'<([^>]+)>; rel="next"', headers.get("Link") or "")
        if not following:
            return
        url = following[1]


def arena(board):
    """One Arena leaderboard: ({category: {name: rating}}, {category: {name:
    its standard error}})."""
    ratings, errors, offset, total = {}, {}, 0, 1
    while offset < total:
        page = fetch_json(
            "https://datasets-server.huggingface.co/rows"
            f"?dataset={ARENA}&config={board}&split=latest&offset={offset}&length=100"
        )
        total = page["num_rows_total"]
        offset += 100
        for row in (item["row"] for item in page["rows"]):
            value = row.get("rating", row.get("score"))
            if value is None:
                continue
            # The same model with more or less thinking is listed more than
            # once. What it can do is its best.
            names = ratings.setdefault(row["category"], {})
            key = same_name(row["model_name"])
            if key in names and names[key] >= value:
                continue
            names[key] = value
            # The interval is a 95% one: two standard errors either way.
            lower = row.get("rating_lower", row.get("score_ci_lower"))
            upper = row.get("rating_upper", row.get("score_ci_upper"))
            if lower is not None and upper is not None:
                errors.setdefault(row["category"], {})[key] = max(upper - lower, 0) / 3.92
    return ratings, errors


# --- Names ------------------------------------------------------------------

# How a leaderboard ran a model, not which model it is.
HOW_IT_RAN = re.compile(
    r"\((max|x?high|medium|low|minimal|(non-)?thinking|no thinking|reasoning|preview|[bf]p?16|fp8|nvfp4|bf16)\)"
)


def same_name(name):
    """One spelling for "Qwen/Qwen3-30B-A3B-Instruct-2507" and "Qwen3 30B A3B (2507)"."""
    name = HOW_IT_RAN.sub("", name.rsplit("/", 1)[-1].lower())
    name = re.sub(r"[-_ ](it|instruct|chat|bf16|nvfp4)(?=$|[-_ (])", "", name)
    return re.sub(r"[^a-z0-9]", "", name)


# A size such as "24b", "e4b" or "30b-a3b" in a name, and a release such as
# "2506" at its end.
SIZE = re.compile(r"(?<![a-z0-9.])e?\d+(?:\.\d+)?b(?:[-_]?a\d+(?:\.\d+)?b)?(?![a-z0-9])")
RELEASE = re.compile(r"\d{4}$")


def without_size(name):
    """ "mistral-small-3.2-24b-instruct-2506" -> "mistralsmall322506": Arena
    leaves the size out of a name that has a release number."""
    plain = re.sub(r"[-_ ](it|instruct|chat)(?=$|[-_ ])", "", name.rsplit("/", 1)[-1].lower())
    return re.sub(r"[^a-z0-9]", "", SIZE.sub("", plain))


def matched(table, names):
    """Adds to `table` (a leaderboard: {name: value}) the models in `names` that
    it has under a shorter spelling, if only one of them has it."""
    found = {}
    for name in names:
        if name in table:
            continue
        short = without_size(name)
        # Only with a release number, which says which model it is: "qwen3"
        # alone could be any of eight sizes.
        if RELEASE.search(short) and short in table and short != same_name(name):
            found.setdefault(short, []).append(same_name(name))
    for short, longer in found.items():
        if len(longer) == 1:
            table[longer[0]] = table[short]
    return table


# --- Scores -----------------------------------------------------------------


def line(pairs):
    """The straight line through (x, y) pairs, and how well it fits: 0 to 1."""
    xs, ys = zip(*pairs)
    mean_x, mean_y = statistics.mean(xs), statistics.mean(ys)
    spread_x = sum((x - mean_x) ** 2 for x in xs)
    spread_y = sum((y - mean_y) ** 2 for y in ys)
    both = sum((x - mean_x) * (y - mean_y) for x, y in pairs)
    if not spread_x or not spread_y:
        return 0.0, mean_y, 0.0
    slope = both / spread_x
    return slope, mean_y - slope * mean_x, both**2 / (spread_x * spread_y)


def on_one_scale(tables, judges, scale, errors=None):
    """{name: (score, judges, error)}: the judges' average on the scale of the
    table `scale`. A judge counts by how well it agrees with the scale, and a
    result by how sure its judge is of it (`errors`: {judge: {name: standard
    error}}, on the judge's own scale). `error` is the result's standard error,
    or None where no judge said."""
    errors = errors or {}
    lowest, highest = min(scale.values()), max(scale.values())
    found = {}
    for judge in judges:
        table = tables[judge]
        own = errors.get(judge, {})
        slope, start, weight = 1.0, 0.0, 1.0
        if table is not scale:
            pairs = [(table[name], scale[name]) for name in table if name in scale]
            if len(pairs) < ENOUGH:
                print(f"  {judge}: only {len(pairs)} models in common, left out")
                continue
            slope, start, weight = line(pairs)
            print(f"  {judge}: {len(table)} models, {len(pairs)} in common, agreement {weight:.2f}")
            # A test on which better models do worse says nothing.
            if slope <= 0 or weight < 0.2:
                continue
        for name, value in table.items():
            score = min(max(slope * value + start, lowest), highest)
            error = slope * own[name] if name in own else None
            sure = 1.0 if error is None else 1 / (1 + (error / SURE) ** 2)
            found.setdefault(name, []).append((score, weight * sure, judge, error))
    combined = {}
    for name, scores in found.items():
        total = sum(weight for _, weight, _, _ in scores)
        said = [error for _, _, _, error in scores if error is not None]
        combined[name] = (
            sum(score * weight for score, weight, _, _ in scores) / total,
            [judge for _, _, judge, _ in scores],
            min(said) if said else None,
        )
    return combined


def least_squares(rows, targets):
    """The weights that bring each row's weighted sum closest to its target."""
    size = len(rows[0])
    # The normal equations, solved by elimination.
    grid = [
        [sum(row[i] * row[j] for row in rows) for j in range(size)]
        + [sum(row[i] * target for row, target in zip(rows, targets))]
        for i in range(size)
    ]
    for i in range(size):
        pivot = max(range(i, size), key=lambda k: abs(grid[k][i]))
        grid[i], grid[pivot] = grid[pivot], grid[i]
        for k in range(size):
            if k != i:
                factor = grid[k][i] / grid[i][i]
                grid[k] = [x - factor * y for x, y in zip(grid[k], grid[i])]
    return [grid[i][size] / grid[i][i] for i in range(size)]


class Facts(NamedTuple):
    lab: str
    # Its number of weights, as a power of two, and years since 2025.
    size: float
    age: float


def facts_of(models):
    facts = {}
    for model in models:
        parameters = (model.get("safetensors") or {}).get("total")
        if parameters:
            made = datetime.date.fromisoformat(model["createdAt"][:10])
            years = (made - datetime.date(2025, 1, 1)).days / 365
            lab = model["id"].split("/")[0]
            facts.setdefault(same_name(model["id"]), Facts(lab, math.log2(parameters / 1e9), years))
    return facts


def weigh_claims(ranked, claimed, facts):
    """What `claimed` results are worth, learned from the models that have both
    those and a rank: {name: points}.

    A maker picks the tests and the settings. A small model that claims the
    results of a large one is usually not as good as a large one.

    Also gives back how far off such a guess usually is: None with nothing
    to learn from."""
    both = [name for name in claimed if name in ranked and name in facts]
    if len(both) < 2 * ENOUGH:
        return {}, None
    # Numbers near 1, so that the sums lose no precision.
    mean = statistics.mean(claimed[name][0] for name in both)
    rows = {
        name: [1.0, (points - mean) / 100, facts[name].size, facts[name].age]
        for name, (points, *_) in claimed.items()
        if name in facts
    }
    weights = least_squares([rows[name] for name in both], [ranked[name][0] for name in both])
    guess = {name: sum(w * x for w, x in zip(weights, row)) for name, row in rows.items()}
    error = statistics.mean(abs(guess[name] - ranked[name][0]) for name in both)
    print(
        f"  claims: {len(both)} models to learn from, off by {error:.0f} points; worth {weights[1] / 100:.2f}"
        f" a point, {weights[2]:+.0f} points per doubling in size, {weights[3]:+.0f} a year"
    )
    # A guess gets the low end of what it could be. Twice as low for a lab
    # nobody ranks: nothing says how its claims hold up.
    known = {facts[name].lab for name in ranked if name in facts}
    guesses = {name: points - error * (1 if facts[name].lab in known else 2) for name, points in guess.items()}
    return guesses, error


def unsure_with_claims(ranked, guess, error):
    """`ranked`, where a rating has few votes yet, moved towards what the
    model's page claims: each counts by how sure it is (the inverse of its
    variance). A rating with many votes hardly moves."""
    if not error:
        return ranked
    # From the mean distance to a standard deviation, for a normal spread.
    claim_variance = (1.25 * error) ** 2
    moved = dict(ranked)
    for name, (points, judges, rated) in ranked.items():
        if name not in guess or rated is None:
            continue
        rating_variance = max(rated, SURE / 2) ** 2
        share = rating_variance / (rating_variance + claim_variance)
        moved[name] = (points + share * (guess[name] - points), judges, rated)
    return moved


def weigh_facts(ranked, facts):
    """What a model nobody tested is worth, from its size and age alone, learned
    from the models that have a rank: {name: points}. The low end of what it
    could be, so that a tested model wins whenever it's about as good."""
    both = [name for name in ranked if name in facts]
    if len(both) < 2 * ENOUGH:
        return {}
    # Not beyond what it learned from: a model newer than every ranked one is
    # taken for as new as the newest.
    newest = max(facts[name].age for name in both)
    rows = {name: [1.0, fact.size, min(fact.age, newest)] for name, fact in facts.items()}
    weights = least_squares([rows[name] for name in both], [ranked[name][0] for name in both])
    guess = {name: sum(w * x for w, x in zip(weights, row)) for name, row in rows.items()}
    error = statistics.mean(abs(guess[name] - ranked[name][0]) for name in both)
    print(
        f"  size and age: {len(both)} models to learn from, off by {error:.0f} points;"
        f" {weights[1]:+.0f} points per doubling in size, {weights[2]:+.0f} a year"
    )
    known = {facts[name].lab for name in ranked if name in facts}
    return {name: points - error * (2 if facts[name].lab in known else 3) for name, points in guess.items()}


def quality(tables, facts, errors=None):
    """{purpose: {name: (points, judges, True if those rank every model themselves)}}.
    `errors`: how sure the judges that rank every model are of each rating,
    as `on_one_scale` takes them."""
    scores = {}
    for purpose, (independent, pages) in JUDGES.items():
        print(purpose)
        scale = tables[independent[0]]
        ranked = on_one_scale(tables, independent, scale, errors)
        claimed = on_one_scale(tables, pages, scale)
        guess, error = weigh_claims(ranked, claimed, facts)
        ranked = unsure_with_claims(ranked, guess, error)
        # Neither a rank nor a result: an estimate, with nobody to name.
        scores[purpose] = {name: (points, [], False) for name, points in weigh_facts(ranked, facts).items()}
        scores[purpose] |= {name: (points, claimed[name][1], False) for name, points in guess.items()}
        scores[purpose] |= {name: (points, judges, True) for name, (points, judges, _) in ranked.items()}
    # No coding test? Then how well it chats says what to expect.
    chat, coding = scores["chat"], scores["coding"]
    slope, start, agreement = line([(chat[name][0], coding[name][0]) for name in chat if name in coding])
    print(f"  coding from chat: agreement {agreement:.2f}")
    for name, (points, _, _) in chat.items():
        coding.setdefault(name, (slope * points + start, [], False))
    return scores


# --- Models -----------------------------------------------------------------


def card_results(model):
    """The standard test results on a model's page: {test: value}."""
    values = {}
    for entry in model.get("evalResults") or []:
        result = entry.get("data", entry)
        dataset = result.get("dataset") or {}
        test = CARD_TESTS.get((dataset.get("id"), dataset.get("task_id")))
        told = json.dumps([result.get("source"), result.get("notes")]).lower()
        if not test or NOT_REUSABLE in told or "with tools" in told:
            continue
        value = result.get("value")
        if isinstance(value, (int, float)) and 0 < value <= 100:
            values.setdefault(test, []).append(value)
    # More than one: it was tried with more and less thinking.
    return {test: statistics.median(found) for test, found in values.items()}


def base_of(repo):
    """The model a GGUF repository was made from, if it's just one."""
    base = (repo.get("cardData") or {}).get("base_model")
    if isinstance(base, list):
        base = base[0] if len(base) == 1 else None
    return base.lower() if isinstance(base, str) else None


def license_of(model):
    card = model.get("cardData") or {}
    name = card.get("license")
    if name == "other":
        name = card.get("license_name")
    return name.lower() if isinstance(name, str) else None


def exact_quant_of(path):
    """("Q4_K_XL", 1, 2) for part 1 of 2, from a file's path; None for other files."""
    kinds = r"MXFP4(?:_MOE)?|TQ1_0|I?Q\d_(?:K_(?:XL|L|M|S)|K|0|1|NL|XXS|XS|M|S)"
    found = re.search(rf"[-.]({kinds})(?:-(\d{{5}})-of-(\d{{5}}))?\.gguf$", path, re.IGNORECASE)
    return (found[1].upper(), int(found[2] or 1), int(found[3] or 1)) if found else None


def quant_of(path):
    """The same, as one of the usual kinds. "XL" keeps the parts that matter
    most at a higher quality."""
    found = exact_quant_of(path)
    return found and (re.sub(r"K_X?L$", "K_M", found[0]), *found[1:])


def sets_of(tree, kind_of):
    """The model files by kind: {kind: {(file, how many parts): {number: part}}}."""
    sets = {}
    for item in tree:
        found = kind_of(item["path"])
        if not found or not digest_of(item) or is_mtp(item["path"]) or is_mmproj(item["path"]):
            continue
        quant, part, parts = found
        whole = re.sub(r"-\d{5}-of-\d{5}", "", item["path"])
        sets.setdefault(quant, {}).setdefault((whole, parts), {})[part] = part_of(item)
    return sets


def digest_of(item):
    digest = (item.get("lfs") or {}).get("oid", "")
    return digest if re.fullmatch(r"[0-9a-f]{64}", digest) else None


def part_of(item):
    return {"path": item["path"], "bytes": item["size"], "sha256": digest_of(item)}


def is_mtp(path):
    return path.rsplit("/", 1)[-1].lower().startswith("mtp-")


def is_mmproj(path):
    return path.rsplit("/", 1)[-1].lower().startswith("mmproj")


def mmproj_file_of(tree):
    """The file that turns a picture into what the model reads (its projector,
    mmproj). With it, a model that was trained on pictures can see them."""
    found = [item for item in tree if is_mmproj(item["path"]) and item["path"].endswith(".gguf") and digest_of(item)]

    def precision(item):
        name = item["path"].rsplit("/", 1)[-1].upper()
        # 16 bits as publishers recommend; 32 is twice the size for nothing.
        for rank, tag in enumerate(["F16", "BF16", "Q8_0"]):
            if re.search(rf"(^|[-_.]){tag}([-_.]|$)", name):
                return rank
        return 4 if "F32" in name else 3

    found.sort(key=lambda item: ("/" in item["path"], precision(item), item["size"]))
    return part_of(found[0]) if found else None


def mtp_file_of(tree):
    """The small file some models have beside them that guesses the next few
    tokens (multi-token prediction), so that replies come faster. Others have it
    built in."""
    found = [item for item in tree if is_mtp(item["path"]) and item["path"].endswith(".gguf") and digest_of(item)]
    # The one a publisher puts beside the models is the one to use. Otherwise 8
    # bits, or else the smallest.
    found.sort(key=lambda item: ("/" in item["path"], "Q8_0" not in item["path"].upper(), item["size"]))
    return part_of(found[0]) if found else None


def files_of(tree, parameters):
    """The files to offer, one set per compression, the best quality first."""
    sets = sets_of(tree, quant_of)
    files, smallest = [], math.inf
    # A model trained in 4 bits: its own format loses nothing.
    for quant in ["MXFP4"] if "MXFP4" in sets else QUANTS:
        complete = []
        for (_, count), parts in sets.get(quant, {}).items():
            size = sum(part["bytes"] for part in parts.values())
            expected = parameters * QUANTS.get(quant, 4.9) / 8
            # Much smaller than the model: a helper that came with it.
            if len(parts) == count and 0.45 < size / expected < 1.5:
                complete.append((size, [parts[number] for number in sorted(parts)]))
        if not complete:
            continue
        # Two of one kind (plain and "UD"): the larger keeps more. One that
        # saves nothing over a better kind isn't worth a choice.
        size, parts = max(complete, key=lambda found: found[0])
        if size <= LARGEST and size < 0.95 * smallest:
            files.append({"quant": quant, "parts": parts})
            smallest = size
    return files


def more_files_of(tree, parameters, files):
    """Every other version of the model, the best quality first. Not those
    that a better one is as small as."""
    sets = sets_of(tree, exact_quant_of)
    offered = {file["parts"][0]["path"]: size_of(file) for file in files}
    more, smallest = [], math.inf
    for quant, bits in ALL_QUANTS.items():
        for (_, count), parts in sorted(sets.get(quant, {}).items(), key=lambda found: found[0]):
            ordered = [parts[number] for number in sorted(parts)]
            size = size_of({"parts": ordered})
            # The smallest kinds keep some parts at a far higher quality, so
            # only a file that's much too small is something else.
            whole = len(parts) == count and size > 0.45 * parameters * bits / 8
            if ordered[0]["path"] not in offered and whole and size <= LARGEST and size < smallest:
                more.append({"quant": quant, "parts": ordered})
            if whole:
                smallest = min(smallest, size)
    return more


# The sizes of the number kinds in a GGUF header: u8 i8 u16 i16 u32 i32 f32
# bool, (string, list), u64 i64 f64.
NUMBERS = {0: "B", 1: "b", 2: "H", 3: "h", 4: "I", 5: "i", 6: "f", 7: "?", 10: "Q", 11: "q", 12: "d"}


def header(data):
    """The named values at the start of a GGUF file, up to its vocabulary."""
    at, values = 24, {}

    def number(kind):
        nonlocal at
        value = struct.unpack_from("<" + kind, data, at)[0]
        at += struct.calcsize(kind)
        return value

    def text():
        nonlocal at
        length = number("Q")
        at += length
        if at > len(data):
            raise struct.error("cut off")
        return data[at - length : at].decode("utf-8", "replace")

    def value(kind):
        if kind == 8:
            return text()
        if kind == 9:
            inner = number("I")
            return [value(inner) for _ in range(number("Q"))]
        return number(NUMBERS[kind])

    if data[:4] != b"GGUF":
        raise ValueError("not a GGUF file")
    for _ in range(struct.unpack_from("<Q", data, 16)[0]):
        try:
            name = text()
            if name.startswith("tokenizer."):
                break
            values[name] = value(number("I"))
        except (struct.error, KeyError):
            break
    return values


# How often a layer sees the whole context, for kinds whose files leave it out.
WHOLE_EVERY = {"gemma2": 2, "gemma3": 6, "gpt-oss": 2}
# The values that may be given per layer, and are read that way.
PER_LAYER = {
    "attention.head_count", "attention.head_count_kv", "attention.sliding_window_pattern",
    "attention.recurrent_layers", "feed_forward_length",
}  # fmt: skip
# What llama.cpp adds to a window: the prompt is read in pieces of this size.
PIECE = 512


def shape_of(values, parameters):
    """What running a model takes. The same sums as in first_run/gguf.rs, which
    does them for the files already on a computer.

    - `cache_per_token`: memory for each token of context.
    - `cache_fixed`: memory for the layers that only look back a little way.
    - `expert_share`, `experts_used`: how much of it is experts, and how many
      of those one token of a reply reads.
    - `table_share`: how much of it are tables, of which a token reads a line.
      They stay in RAM at no cost.
    - `passes`: how often a token goes through the layers, where that isn't once.
    - `mtp`: true if it has layers that guess the next few tokens.
    """
    kind = values["general.architecture"]

    def get(name, missing=0):
        found = values.get(f"{kind}.{name}", missing) or missing
        # Some models give a number per layer where most give one. Where one
        # is needed, the largest is the one that takes the memory.
        if isinstance(found, list) and name not in PER_LAYER:
            return max(found, default=missing)
        return found

    def per_layer(name, missing=0):
        found = get(name, missing)
        return found if isinstance(found, list) else [found] * layers

    layers = get("block_count") - get("nextn_predict_layers")
    heads, width = per_layer("attention.head_count"), get("embedding_length")
    cached = per_layer("attention.head_count_kv", heads)
    key = get("attention.key_length", width // heads[0])
    value = get("attention.value_length", width // heads[0])
    window = get("attention.sliding_window")
    pattern = get("attention.sliding_window_pattern", WHOLE_EVERY.get(kind, 0) if window else 0)
    every = get("full_attention_interval")
    no_cache = get("attention.recurrent_layers", [bool(every) and (i + 1) % every != 0 for i in range(layers)])
    if not isinstance(pattern, list):
        pattern = [bool(pattern) and (i + 1) % pattern != 0 for i in range(layers)]
    loop = range(get("loop.start"), get("loop.end"))
    per_token = fixed = repeats = 0
    for i in range(layers):
        times = get("loop.count", 1) if i in loop else 1
        repeats += times
        if no_cache[i]:
            continue
        if pattern[i]:
            size = get("attention.key_length_swa", key) + get("attention.value_length_swa", value)
            fixed += times * cached[i] * size * 2 * (window + PIECE)
        else:
            per_token += times * cached[i] * (key + value) * 2
    shape = {
        "architecture": kind,
        "context": get("context_length"),
        "cache_per_token": per_token,
        "cache_fixed": fixed,
    }
    if get("nextn_predict_layers"):
        shape["mtp"] = True
    if repeats > layers:
        shape["passes"] = round(repeats / layers, 2)
    experts, used = get("expert_count"), get("expert_used_count")
    sparse = layers - get("leading_dense_block_count")
    inner = get("expert_feed_forward_length") or max(per_layer("feed_forward_length"))
    share = 0
    if experts and used:
        # Three matrices each. Capped, because some layers may differ.
        share = min(3 * width * inner * experts * sparse / parameters, 0.97)
        shape |= {"expert_share": round(share, 3), "experts_used": round(used / experts, 4)}
    if get("embedding_length_per_layer_input"):
        attention = sum(2 * width * (heads[i] * key + cached[i] * value) for i in range(layers))
        inner = get("expert_shared_feed_forward_length") if share else max(per_layer("feed_forward_length"))
        dense = 3 * width * inner
        vocabulary = 262144 * width
        read = (attention + layers * dense + vocabulary) / parameters
        shape["table_share"] = round(max(1 - share - read, 0), 3)
    return shape


def nice_name(model_id):
    """ "Qwen/Qwen3.8-27B-Instruct" -> "Qwen3.8 27B"."""
    name = re.sub(r"-(it|instruct|chat)(?=$|-)", "", model_id.rsplit("/", 1)[-1], flags=re.IGNORECASE)
    return name if name.startswith("gpt-") else name.replace("-", " ")


def candidates(labs, repos):
    """(the lab's model, the GGUF repository to use) for every model we could offer."""
    chosen = {}
    for repo in repos:
        model = labs.get(base_of(repo))
        if not model or repo.get("gated") or NOT_CHAT.search(model["id"].rsplit("/", 1)[-1]):
            continue
        # What its page says it does, if it says: embeddings, images, speech
        # and the like aren't for talking to.
        if model.get("pipeline_tag") not in TALKS:
            continue
        # Some publishers put the lab's name in front. Any other difference: a
        # changed copy.
        lab, name = model["id"].split("/")
        copy = re.sub(r"-GGUF$", "", repo["id"].split("/")[1], flags=re.IGNORECASE)
        if same_name(copy) not in (same_name(name), same_name(f"{lab}_{name}")):
            continue
        publisher = PUBLISHERS.index(repo["id"].split("/")[0])
        # By name, because a lab's untrained and trained versions share theirs,
        # and a publisher may name the wrong one of the two.
        before = chosen.get(same_name(name))
        if not before or publisher < before[0]:
            chosen[same_name(name)] = (publisher, model, repo)
    return [(model, repo) for _, model, repo in chosen.values()]


def size_of(files):
    return sum(part["bytes"] for part in files["parts"])


def usual_size(model):
    """Its size at 4 bits, where models are compared: of those kept at 8 bits
    and those squeezed to 2, the smaller file says nothing."""
    files = model["files"]
    four = [file for file in files if file.get("quant") in ("Q4_K_M", "IQ4_XS")]
    return size_of((four or files)[0])


def read_per_token(model):
    """The bytes one token of a reply reads, which decides the speed."""
    idle = model.get("expert_share", 0) * (1 - model.get("experts_used", 0)) + model.get("table_share", 0)
    return usual_size(model) * (1 - idle) * model.get("passes", 1)


def without_outdone(models):
    """Leaves out every model that another one beats at everything: as small,
    as fast, and clearly better. The rest is still a choice."""
    clearly = 25

    def beats(a, b):
        # Only what someone tested: an estimate mustn't push out a model
        # whose results are known.
        return (
            bool(a["chat"]["judges"])
            and usual_size(a) <= 1.05 * usual_size(b)
            and read_per_token(a) <= 1.15 * read_per_token(b)
            and all(a[purpose]["points"] >= b[purpose]["points"] + clearly for purpose in JUDGES)
        )

    return [model for model in models if not any(beats(other, model) for other in models)]


def describe(model, repo, scores, runnable):
    """One model as Anvil reads it, or the reason it isn't offered."""
    license = license_of(model) or license_of(repo)
    if license not in LICENSES:
        return None, f"license {license}"
    name = same_name(model["id"])
    if name not in scores["chat"]:
        return None, "nobody we can quote has tested it"
    if scores["chat"][name][0] < LEAST_POINTS:
        return None, "too weak"
    parameters = (repo.get("gguf") or {}).get("total") or (model.get("safetensors") or {}).get("total")
    if parameters and parameters < LEAST_PARAMETERS:
        return None, "too small to do what Anvil asks"
    tree = fetch_json(f"{HUB}/api/models/{repo['id']}/tree/{repo['sha']}?recursive=true")
    files = files_of(tree, parameters)
    if not files:
        return None, "no file of a useful size"
    first = files[-1]["parts"][0]["path"]
    start = fetch(
        f"{HUB}/{repo['id']}/resolve/{repo['sha']}/{first}", {"Range": "bytes=0-262143"}, limit=262144
    )[0]
    try:
        shape = shape_of(header(start), parameters)
    except (LookupError, TypeError, ValueError, ArithmeticError, struct.error, MemoryError) as error:
        return None, f"unusual header: {error!r}"
    if shape["architecture"] not in runnable:
        return None, f"Anvil's llama.cpp can't run {shape['architecture']}"
    described = {
        "id": model["id"],
        "name": nice_name(model["id"]),
        "repo": repo["id"],
        "revision": repo["sha"],
        "license": license,
        "released": model["createdAt"][:10],
        "parameters": parameters,
        **shape,
    }
    for purpose, table in scores.items():
        points, judges, ranked = table[name]
        described[purpose] = {
            "points": round(points),
            "judges": sorted({SHOWN_AS[judge] for judge in judges}),
            "ranked": ranked,
        }
    described |= {"files": files, "more_files": more_files_of(tree, parameters, files)}
    if not shape.get("mtp") and (mtp := mtp_file_of(tree)):
        described["mtp_file"] = mtp
    if mmproj := mmproj_file_of(tree):
        described["mmproj_file"] = mmproj
    return described, None


def build():
    fields = [
        "cardData", "downloads", "gated", "sha", "gguf", "safetensors", "createdAt", "evalResults", "pipeline_tag",
    ]  # fmt: skip
    expand = "&".join(f"expand[]={field}" for field in fields)
    labs = {}
    for lab in LABS:
        # The most downloaded, and the newest: a model out this week has few
        # downloads yet.
        for model in hub_models(f"author={lab}&{expand}", pages=2):
            labs[model["id"].lower()] = model
        for model in hub_models(f"author={lab}&{expand}", pages=1, sort="createdAt"):
            labs[model["id"].lower()] = model
    print(f"{len(labs)} models from {len(LABS)} labs")
    repos = {
        repo["id"]: repo
        for publisher in PUBLISHERS
        for sort, pages in (("downloads", 5), ("createdAt", 2))
        for repo in hub_models(f"author={publisher}&filter=gguf&{expand}", pages=pages, sort=sort)
    }.values()
    # With style control: what an answer says, not how long it is.
    text, text_errors = arena("text_style_control")
    webdev, webdev_errors = arena("webdev")
    agent, agent_errors = arena("agent")
    tables = {
        "arena_text": text["overall"],
        "arena_coding": text["coding"],
        "arena_webdev": webdev["overall"],
        "arena_agent": agent["overall"],
    }
    errors = {
        "arena_text": text_errors.get("overall", {}),
        "arena_coding": text_errors.get("coding", {}),
        "arena_webdev": webdev_errors.get("overall", {}),
        "arena_agent": agent_errors.get("overall", {}),
    }
    ids = [model["id"] for model in labs.values()]
    for judge, table in tables.items():
        matched(table, ids)
        matched(errors[judge], ids)
    for test in CARD_TESTS.values():
        tables[test] = {}
    for model in labs.values():
        for test, value in card_results(model).items():
            tables[test][same_name(model["id"])] = value
    facts = facts_of(labs.values())
    scores = quality(tables, facts, errors)
    runnable = set(json.loads(RUNTIMES.read_text(encoding="utf-8"))["architectures"])

    models = []
    for model, repo in candidates(labs, repos):
        # One file that can't be read leaves out one model, not the whole list.
        # `problems` still stops a list that lost too many.
        try:
            described, why_not = describe(model, repo, scores, runnable)
        except (OSError, ValueError, LookupError, TypeError, ArithmeticError, struct.error, MemoryError) as error:
            described, why_not = None, f"couldn't read it: {error!r}"
        if described:
            models.append(described)
        else:
            print(f"  without {model['id']}: {why_not}")
    models = without_outdone(models)
    models.sort(key=lambda model: (-model["chat"]["points"], model["id"]))
    today = datetime.datetime.now(datetime.UTC).date().isoformat()
    return {
        "schema": 1,
        "built": today,
        "sources": [
            {"name": "Arena, with style control", "url": f"{HUB}/datasets/{ARENA}", "license": "CC BY 4.0"},
            {"name": "Hugging Face model pages", "url": HUB},
        ],
        "models": models,
        # How good other models are, for someone who already has one.
        "known": {
            name: [round(scores["chat"][name][0]), round(scores["coding"][name][0])]
            for name in sorted(facts)
            if name in scores["chat"]
        },
    }


def problems(new, old):
    """Why `new` shouldn't replace `old`. A site that changed or went down
    should leave yesterday's list in place, not an empty one."""
    found = []
    if len(new["models"]) < 15:
        found.append(f"only {len(new['models'])} models")
    if old and len(new["models"]) < 0.6 * len(old["models"]):
        found.append(f"{len(old['models'])} models became {len(new['models'])}")
    if not any(size_of(model["files"][-1]) < 4 * 2**30 for model in new["models"]):
        found.append("nothing for a small computer")
    if not any("Arena" in model["chat"]["judges"] for model in new["models"]):
        found.append("no model matched an Arena name")
    # There have been several of each since this list began. None at all means
    # that the files say it differently now, not that there are none.
    if not any(model.get("expert_share") for model in new["models"]):
        found.append("no mixture of experts")
    if not any(model.get("mtp") or model.get("mtp_file") for model in new["models"]):
        found.append("no model that guesses ahead (MTP)")
    return found


def main():
    out = sys.argv[1]
    old = None
    if len(sys.argv) > 2:
        try:
            with open(sys.argv[2], encoding="utf-8") as file:
                old = json.load(file)
        except (OSError, ValueError) as error:
            print(f"no earlier list: {error}")
    new = build()
    if found := problems(new, old):
        sys.exit("Not publishing: " + "; ".join(found))
    with open(out, "w", encoding="utf-8", newline="\n") as file:
        json.dump(new, file, indent=1, ensure_ascii=False)
        file.write("\n")
    models = new["models"]
    versions = sum(len(model["files"]) + len(model["more_files"]) for model in models)
    experts = sum(bool(model.get("expert_share")) for model in models)
    ahead = sum(bool(model.get("mtp") or model.get("mtp_file")) for model in models)
    seeing = sum(bool(model.get("mmproj_file")) for model in models)
    print(
        f"{len(models)} models in {versions} versions written to {out}: {experts} mixtures of experts, "
        f"{ahead} with MTP, {seeing} that see pictures"
    )


if __name__ == "__main__":
    main()
