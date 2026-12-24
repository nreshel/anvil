"""python scripts/model-list/test_build.py

Nothing here uses the network. The names and the memory sums are also tested in
first_run/list.rs and first_run/gguf.rs: both sides must come to the same.
"""

import struct
import unittest

import build

DIGEST = "0" * 64


def model_id(name, **more):
    return {"id": name, "cardData": {"license": "apache-2.0"}, "createdAt": "2026-01-01T00:00:00", **more}


def gguf(name, base, **more):
    return {"id": name, "cardData": {"base_model": base}, **more}


def offer(name, gib, chat, coding, **more):
    parts = [{"bytes": gib * 2**30}]
    return {"name": name, "files": [{"parts": parts}], "chat": {"points": chat}, "coding": {"points": coding}, **more}


class Names(unittest.TestCase):
    def test_one_model_has_one_name(self):
        for name in ["Qwen/Qwen3-30B-A3B-Instruct-2507", "Qwen3 30B A3B 2507", "qwen3-30b-a3b-instruct-2507"]:
            self.assertEqual(build.same_name(name), "qwen330ba3b2507")
        self.assertNotEqual(build.same_name("Qwen3.5-4B"), build.same_name("Qwen3.5-9B"))

    def test_arena_may_leave_out_the_size_of_a_released_model(self):
        self.assertEqual(build.without_size("mistralai/Mistral-Small-3.2-24B-Instruct-2506"), "mistralsmall322506")
        self.assertEqual(build.without_size("Qwen/Qwen3-30B-A3B-Instruct-2507"), "qwen32507")
        self.assertEqual(build.without_size("google/gemma-3n-E4B-it"), "gemma3n")
        self.assertEqual(build.without_size("Qwen/Qwen2.5-1.5B"), "qwen25")
        table = {"mistralsmall322506": 1338, "qwen3": 1300}
        build.matched(table, ["mistralai/Mistral-Small-3.2-24B-Instruct-2506", "Qwen/Qwen3-8B"])
        self.assertEqual(table["mistralsmall3224b2506"], 1338)
        # Without a release it could be any size.
        self.assertNotIn("qwen38b", table)
        # Two sizes of one release: it can't tell which.
        table = {"model2506": 1200}
        build.matched(table, ["lab/Model-8B-2506", "lab/Model-24B-2506"])
        self.assertEqual(table, {"model2506": 1200})

    def test_a_file_name_says_the_compression_and_the_part(self):
        self.assertEqual(build.quant_of("Q8_0/a-Q8_0-00001-of-00002.gguf"), ("Q8_0", 1, 2))
        self.assertEqual(build.quant_of("a-UD-Q4_K_XL.gguf"), ("Q4_K_M", 1, 1))
        self.assertEqual(build.quant_of("a-UD-IQ3_XXS.gguf"), ("IQ3_XXS", 1, 1))
        self.assertEqual(build.quant_of("gpt-oss-20b-mxfp4.gguf"), ("MXFP4", 1, 1))
        self.assertIsNone(build.quant_of("mmproj-F16.gguf"))
        self.assertIsNone(build.quant_of("README.md"))
        self.assertEqual(build.exact_quant_of("a-UD-Q4_K_XL.gguf"), ("Q4_K_XL", 1, 1))
        for quant in build.ALL_QUANTS:
            self.assertEqual(build.exact_quant_of(f"a-UD-{quant}.gguf"), (quant, 1, 1))


class Scores(unittest.TestCase):
    def test_an_untested_model_is_estimated_from_size_and_age_on_the_low_side(self):
        facts, ranked = {}, {}
        for i in range(20):
            size, age = i % 5, i % 4 / 2
            facts[f"m{i}"] = build.Facts("lab", size, age)
            ranked[f"m{i}"] = (1000 + 40 * size + 60 * age + (5 if i % 2 else -5), ["arena"])
        facts["new"] = build.Facts("lab", 3, 1)
        facts["stranger"] = build.Facts("elsewhere", 3, 1)
        found = build.weigh_facts(ranked, facts)
        self.assertLess(found["new"], 1180)
        self.assertGreater(found["new"], 1160)
        self.assertLess(found["stranger"], found["new"])
        # Not taken further than the newest model it learned from.
        facts["future"] = build.Facts("lab", 3, 9)
        facts["newest"] = build.Facts("lab", 3, 1.5)
        found = build.weigh_facts(ranked, facts)
        self.assertAlmostEqual(found["future"], found["newest"])
        self.assertEqual(build.weigh_facts({}, facts), {})

    def test_a_source_is_brought_to_arenas_scale(self):
        arena = {f"m{i}": 1000 + 10 * i for i in range(20)}
        tables = {"arena": arena, "percent": {name: points / 20 for name, points in arena.items()}}
        tables["percent"]["new"] = 55
        # Better there is worse on Arena: it says nothing.
        tables["upside down"] = {name: -points for name, points in arena.items()} | {"other": 1}
        # Too few models in common to tell.
        tables["short"] = {"m1": 5, "unknown": 7}
        found = build.on_one_scale(tables, ["arena", "percent", "upside down", "short"], arena)
        self.assertAlmostEqual(found["new"][0], 1100)
        self.assertEqual(found["new"][1], ["percent"])
        self.assertAlmostEqual(found["m3"][0], 1030)
        self.assertNotIn("other", found)
        self.assertNotIn("unknown", found)

    def test_a_small_model_isnt_believed_to_be_a_large_one(self):
        facts, ranked, claimed = {}, {}, {}
        for i in range(40):
            size, age, claim = i % 7, (i % 5) / 4, 1200 + 5 * (i % 11)
            facts[f"m{i}"] = build.Facts("known", size, age)
            claimed[f"m{i}"] = (claim, ["test"])
            ranked[f"m{i}"] = (700 + 0.5 * claim + 20 * size + 30 * age, ["arena"])
        for name, lab, size in [("small", "known", 1), ("large", "known", 6), ("stranger", "new", 6)]:
            facts[name] = build.Facts(lab, size, 1)
            claimed[name] = (1250, ["test"])
        guess, error = build.weigh_claims(ranked, claimed, facts)
        self.assertAlmostEqual(guess["large"] - guess["small"], 100, places=3)
        self.assertLessEqual(guess["stranger"], guess["large"])
        self.assertAlmostEqual(error, 0, places=6)
        # With too little to learn from, a claim is worth nothing.
        self.assertEqual(build.weigh_claims({}, claimed, facts), ({}, None))

    def test_a_rating_with_few_votes_counts_for_less(self):
        coding = {f"m{i}": 1000 + 10 * i for i in range(20)}
        agent = dict(coding)
        coding["new"], agent["new"] = 1300, 1100
        errors = {"coding": {name: build.SURE for name in coding} | {"new": 10 * build.SURE}}
        found = build.on_one_scale({"coding": coding, "agent": agent}, ["coding", "agent"], coding, errors)
        # The agent board, sure of itself, counts far more than a rating
        # with a tenth of the usual votes.
        self.assertLess(found["new"][0], 1150)
        self.assertEqual(found["new"][2], 10 * build.SURE)
        self.assertAlmostEqual(found["m3"][0], 1030, delta=10)
        self.assertEqual(found["m3"][2], build.SURE)
        # Without its errors, the rating counts as much as the agent board.
        alike = build.on_one_scale({"coding": coding, "agent": agent}, ["coding", "agent"], coding)
        self.assertGreater(alike["new"][0], 1150)
        self.assertIsNone(alike["new"][2])

    def test_every_source_comes_together(self):
        facts, tables = {}, {"arena_text": {}, "arena_coding": {}, "arena_webdev": {}, "arena_agent": {}}
        for test in build.CARD_TESTS.values():
            tables[test] = {}
        for i in range(60):
            name, size, age = f"m{i}", i % 7, (i % 5) / 4
            facts[name] = build.Facts("known", size, age)
            points = 1100 + 20 * size + 30 * age + (i % 3)
            if i < 40:
                tables["arena_text"][name] = tables["arena_coding"][name] = points
            tables["gpqa"][name] = points / 20
            tables["swe_bench"][name] = points / 25
        errors = {"arena_text": {name: 30.0 for name in tables["arena_text"]}}
        scores = build.quality(tables, facts, errors)
        for purpose in ("chat", "coding"):
            self.assertEqual(len(scores[purpose]), 60)
            self.assertTrue(scores[purpose]["m1"][2])
            self.assertFalse(scores[purpose]["m50"][2])

    def test_an_unsure_rating_moves_towards_the_claims(self):
        ranked = {"sure": (1300, ["arena"], build.SURE), "unsure": (1300, ["arena"], 40.0), "no": (1300, [], None)}
        guess = {"sure": 1200, "unsure": 1200, "no": 1200}
        moved = build.unsure_with_claims(ranked, guess, 32.0)
        self.assertGreater(moved["sure"][0], 1298)
        # Equally unsure of both: halfway.
        self.assertAlmostEqual(moved["unsure"][0], 1250)
        self.assertEqual(moved["no"][0], 1300)
        self.assertEqual(build.unsure_with_claims(ranked, guess, None), ranked)

    def test_arena_keeps_the_best_rating_and_how_sure_it_is(self):
        rows = [
            {"model_name": "Model (low)", "category": "overall", "rating": 1200, "rating_lower": 1190, "rating_upper": 1210},
            {"model_name": "Model (high)", "category": "overall", "rating": 1250, "rating_lower": 1210.8, "rating_upper": 1289.2},
            {"model_name": "Agent", "category": "overall", "score": 1100, "score_ci_lower": 1096, "score_ci_upper": 1104},
            {"model_name": "Unrated", "category": "overall"},
        ]
        page = {"num_rows_total": len(rows), "rows": [{"row": row} for row in rows]}
        fetch, build.fetch_json = build.fetch_json, lambda url: page
        try:
            ratings, errors = build.arena("text")
        finally:
            build.fetch_json = fetch
        self.assertEqual(ratings["overall"], {"model": 1250, "agent": 1100})
        self.assertAlmostEqual(errors["overall"]["model"], 20)
        self.assertAlmostEqual(errors["overall"]["agent"], 8 / 3.92)


class Files(unittest.TestCase):
    def tree(self, files):
        return [{"path": path, "size": int(gib * 2**30), "lfs": {"oid": DIGEST}} for path, gib in files]

    def test_each_compression_is_offered_once_and_whole(self):
        files = build.files_of(
            self.tree(
                [
                    ("a-Q8_0-00002-of-00002.gguf", 4),
                    ("a-Q8_0-00001-of-00002.gguf", 4),
                    ("a-Q4_K_M.gguf", 4.5),
                    ("a-UD-Q4_K_XL.gguf", 4.7),
                    # A part is missing.
                    ("a-Q6_K-00001-of-00002.gguf", 3),
                    # A helper that comes with the model.
                    ("draft/a-Q5_K_M.gguf", 0.4),
                    # Saves next to nothing over the one before.
                    ("a-IQ4_XS.gguf", 4.6),
                ]
            ),
            8e9,
        )
        self.assertEqual([file["quant"] for file in files], ["Q8_0", "Q4_K_M"])
        self.assertEqual([part["path"][-13:-5] for part in files[0]["parts"]], ["of-00002"] * 2)
        self.assertIn("00001-of", files[0]["parts"][0]["path"])
        self.assertIn("UD-Q4", files[1]["parts"][0]["path"])

    def test_a_file_without_a_checksum_isnt_offered(self):
        tree = [{"path": "a-Q4_K_M.gguf", "size": 5 * 2**30}]
        self.assertEqual(build.files_of(tree, 8e9), [])

    def test_the_header_is_read_up_to_where_it_was_cut(self):
        def text(value):
            return struct.pack("<Q", len(value)) + value.encode()

        data = b"GGUF" + struct.pack("<IQQ", 3, 0, 9)
        data += text("general.architecture") + struct.pack("<I", 8) + text("qwen2")
        data += text("qwen2.heads") + struct.pack("<IIQ", 9, 4, 3) + struct.pack("<III", 1, 2, 3)
        data += text("qwen2.cut")
        self.assertEqual(build.header(data), {"general.architecture": "qwen2", "qwen2.heads": [1, 2, 3]})
        with self.assertRaises(ValueError):
            build.header(b"<html>")


class Shapes(unittest.TestCase):
    def shape(self, kind, parameters=1e9, **values):
        named = {f"{kind}.{name.replace('__', '.')}": value for name, value in values.items()}
        return build.shape_of({"general.architecture": kind, **named}, parameters)

    QWEN_7B = {
        "block_count": 28,
        "context_length": 32768,
        "embedding_length": 3584,
        "attention__head_count": 28,
        "attention__head_count_kv": 4,
    }

    def test_every_token_costs_memory_in_layers_that_see_them_all(self):
        self.assertEqual(self.shape("qwen2", **self.QWEN_7B)["cache_per_token"], 57344)

    def test_layers_with_a_window_cost_the_same_for_any_context(self):
        shape = self.shape(
            "gpt-oss",
            20.9e9,
            block_count=24,
            embedding_length=2880,
            feed_forward_length=2880,
            attention__head_count=64,
            attention__head_count_kv=8,
            attention__key_length=64,
            attention__value_length=64,
            attention__sliding_window=128,
            expert_count=32,
            expert_used_count=4,
        )
        self.assertEqual(shape["cache_per_token"], 12 * 8 * 128 * 2)
        self.assertEqual(shape["cache_fixed"], 12 * 8 * 128 * 2 * (128 + 512))
        self.assertAlmostEqual(shape["expert_share"], 0.914, places=2)
        self.assertEqual(shape["experts_used"], 0.125)

    def test_layers_that_keep_a_summary_cost_nothing_and_repeated_ones_more(self):
        shape = self.shape(
            "qwen35",
            block_count=65,
            nextn_predict_layers=1,
            embedding_length=5120,
            attention__head_count=24,
            attention__head_count_kv=4,
            attention__key_length=256,
            attention__value_length=256,
            full_attention_interval=4,
        )
        self.assertEqual(shape["cache_per_token"], 65536)
        self.assertTrue(shape["mtp"])
        loops = self.shape("inkling2_loop", **self.QWEN_7B, loop__start=7, loop__end=21, loop__count=3)
        self.assertEqual((loops["cache_per_token"], loops["passes"]), (57344 * 2, 2.0))

    def test_a_number_given_per_layer_is_read_as_the_largest(self):
        # A mixture whose feed-forward size and expert counts come per layer:
        # once that tried to make a list of billions of items.
        shape = self.shape(
            "mixed",
            20e9,
            block_count=4,
            embedding_length=[2048, 2048, 2048, 2048],
            feed_forward_length=[0, 1024, 1024, 1024],
            attention__head_count=16,
            attention__head_count_kv=4,
            expert_count=[64, 64, 64, 64],
            expert_used_count=8,
        )
        self.assertEqual(shape["experts_used"], 0.125)
        self.assertAlmostEqual(shape["expert_share"], 3 * 2048 * 1024 * 64 * 4 / 20e9, places=3)


def file(path, gib):
    return {"path": path, "size": int(gib * 2**30), "lfs": {"oid": DIGEST}}


class Files(unittest.TestCase):
    # 9 billion weights: 8.9 GiB at 8 bits.
    TREE = [
        file("a-Q8_0.gguf", 8.9),
        file("a-UD-Q4_K_XL.gguf", 5.6),
        file("a-Q4_K_M.gguf", 5.3),
        # As small as a better one.
        file("a-Q4_0.gguf", 5.3),
        file("a-Q3_K_S.gguf", 4.0),
        file("a-UD-IQ2_M.gguf", 3.4),
        file("a-UD-IQ1_S-00001-of-00002.gguf", 1.5),
        file("a-UD-IQ1_S-00002-of-00002.gguf", 1.2),
        # Half of it is missing.
        file("a-UD-IQ1_M-00001-of-00002.gguf", 1.6),
        file("dspark-a-Q6_K.gguf", 0.5),
        file("MTP/mtp-a-F16.gguf", 0.8),
        file("MTP/mtp-a-Q8_0.gguf", 0.4),
        file("MTP/README.md", 0),
        file("mmproj-F32.gguf", 1.6),
        file("mmproj-BF16.gguf", 0.8),
        file("mmproj-F16.gguf", 0.8),
        file("mmproj-Q8_0.gguf", 0.5),
    ]

    def test_every_version_counts_unless_a_better_one_is_as_small(self):
        files = build.files_of(self.TREE, 9e9)
        self.assertEqual([found["quant"] for found in files], ["Q8_0", "Q4_K_M"])
        more = build.more_files_of(self.TREE, 9e9, files)
        self.assertEqual([found["quant"] for found in more], ["Q4_K_M", "Q3_K_S", "IQ2_M", "IQ1_S"])
        self.assertEqual(len(more[-1]["parts"]), 2)

    def test_the_file_that_guesses_ahead_is_found(self):
        self.assertEqual(build.mtp_file_of(self.TREE)["path"], "MTP/mtp-a-Q8_0.gguf")
        # The publisher's own choice.
        self.assertEqual(build.mtp_file_of([*self.TREE, file("mtp-a.gguf", 0.4)])["path"], "mtp-a.gguf")
        self.assertIsNone(build.mtp_file_of(self.TREE[:3]))

    def test_the_file_that_lets_it_see_is_found(self):
        # 16 bits, as publishers recommend. Not a version of the model itself.
        self.assertEqual(build.mmproj_file_of(self.TREE)["path"], "mmproj-F16.gguf")
        without = [item for item in self.TREE if item["path"] != "mmproj-F16.gguf"]
        self.assertEqual(build.mmproj_file_of(without)["path"], "mmproj-BF16.gguf")
        only = [file("mmproj-F32.gguf", 1.6), file("mmproj-model-Q8_0.gguf", 0.5)]
        self.assertEqual(build.mmproj_file_of(only)["path"], "mmproj-model-Q8_0.gguf")
        self.assertIsNone(build.mmproj_file_of(self.TREE[:3]))
        found = build.files_of([*self.TREE, file("mmproj-model-Q4_K_M.gguf", 0.3)], 9e9)
        self.assertNotIn("mmproj", str(found))


class Choices(unittest.TestCase):
    def test_only_plain_copies_of_a_labs_model_count(self):
        labs = {
            model["id"].lower(): model
            for model in [model_id("Qwen/Qwen3.8-27B"), model_id("google/gemma-4-12b-it"), model_id("Qwen/Qwen3-VL-8B")]
        }
        repos = [
            gguf("ggml-org/gemma-4-12b-it-GGUF", "google/gemma-4-12b-it"),
            gguf("unsloth/gemma-4-12b-it-GGUF", ["google/gemma-4-12b-it"]),
            gguf("bartowski/Qwen_Qwen3.8-27B-GGUF", "Qwen/Qwen3.8-27B"),
            gguf("bartowski/Qwen3.8-27B-Spicy-GGUF", "Qwen/Qwen3.8-27B"),
            gguf("unsloth/Qwen3-VL-8B-GGUF", "Qwen/Qwen3-VL-8B"),
            gguf("unsloth/Merged-GGUF", ["Qwen/Qwen3.8-27B", "google/gemma-4-12b-it"]),
        ]
        chosen = {repo["id"] for _, repo in build.candidates(labs, repos)}
        self.assertEqual(chosen, {"unsloth/gemma-4-12b-it-GGUF", "bartowski/Qwen_Qwen3.8-27B-GGUF"})

    def test_a_model_too_small_to_work_isnt_offered(self):
        model = model_id("ibm-granite/granite-4.0-350m", safetensors={"total": 352_000_000})
        repo = {"id": "unsloth/granite-4.0-350m-GGUF", "sha": "a" * 40}
        scores = {"chat": {build.same_name(model["id"]): (1133, [], False)}}
        self.assertEqual(build.describe(model, repo, scores, {"granite"}), (None, "too small to do what Anvil asks"))

    def test_a_model_for_embeddings_or_images_isnt_offered(self):
        labs = {"allenai/specter3": model_id("allenai/specter3", pipeline_tag="feature-extraction")}
        repos = [gguf("unsloth/specter3-GGUF", "allenai/specter3")]
        self.assertEqual(build.candidates(labs, repos), [])

    def test_a_model_stays_unless_another_beats_it_at_everything(self):
        good = offer("good", 5, 1400, 1400)
        # Larger and worse.
        outdone = offer("outdone", 8, 1300, 1300)
        smaller = offer("smaller", 2, 1200, 1200)
        # Worse, but a mixture of experts is quicker.
        quick = offer("quick", 8, 1300, 1300, expert_share=0.9, experts_used=0.05)
        close = offer("close", 5, 1390, 1390)
        for model in [good, outdone, smaller, quick, close]:
            model["chat"]["judges"] = ["Arena"]
        left = build.without_outdone([good, outdone, smaller, quick, close])
        self.assertEqual([model["name"] for model in left], ["good", "smaller", "quick", "close"])
        # An estimate doesn't push out a tested model, however good it looks.
        guessed = offer("guessed", 1, 1500, 1500)
        guessed["chat"]["judges"] = []
        left = build.without_outdone([guessed, smaller])
        self.assertEqual([model["name"] for model in left], ["guessed", "smaller"])


class Publishing(unittest.TestCase):
    def list(self, count, **more):
        models = [offer(f"m{i}", 2, 1300, 1300) for i in range(count)]
        for model in models:
            model["chat"]["judges"] = ["Arena"]
        if models:
            models[0] |= {"expert_share": 0.9, "mtp": True}
        return {"models": models, **more}

    def test_a_bad_day_at_a_source_doesnt_replace_a_good_list(self):
        self.assertEqual(build.problems(self.list(25), None), [])
        self.assertEqual(build.problems(self.list(25), self.list(28)), [])
        self.assertTrue(build.problems(self.list(3), None))
        self.assertTrue(build.problems(self.list(16), self.list(30)))
        unranked = self.list(25)
        for model in unranked["models"]:
            model["chat"]["judges"] = []
        self.assertTrue(build.problems(unranked, None))
        for kind in ["expert_share", "mtp"]:
            without = self.list(25)
            del without["models"][0][kind]
            self.assertEqual(len(build.problems(without, None)), 1)
        separate = self.list(25)
        del separate["models"][0]["mtp"]
        separate["models"][1]["mtp_file"] = {"path": "mtp-a.gguf"}
        self.assertEqual(build.problems(separate, None), [])


if __name__ == "__main__":
    unittest.main()
