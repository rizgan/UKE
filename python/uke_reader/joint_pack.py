"""Frozen joint-packing policy for explicit multi-hop questions."""

import hashlib
import json
import os
import re
from collections import Counter
from functools import lru_cache
from pathlib import Path

LIMIT = 1600
STOP = set(
    "a an and are as at be been being by did do does for from had has have how i in "
    "into is it its of on or that the their them these they this those to was were "
    "what when where which who whom why will with would".split()
)


@lru_cache(maxsize=1)
def encoder():
    import tiktoken

    cache = Path(os.environ["TIKTOKEN_CACHE_DIR"])
    asset = cache / "fb374d419588a4632f3f557e76b4b70aebbca790"
    expected = "446a9538cb6c348e3516120d7c08b09f57c36495e2acfffe59a5bf8b0cfb1a2d"
    if hashlib.sha256(asset.read_bytes()).hexdigest() != expected:
        raise ValueError("invalid tokenizer asset")
    return tiktoken.get_encoding("o200k_harmony")


def refs(rows):
    return [row['ref'] for row in rows]


def serialize(rows):
    return json.dumps([dict(title=row['title'], text=row['text'], id=i)
                       for i, row in enumerate(rows)], ensure_ascii=False)


def tokens(rows):
    return len(encoder().encode_ordinary(serialize(rows))) if rows else 0


def with_ids(rows):
    return [dict(row, id=i) for i, row in enumerate(rows)]


def reservation(first, second):
    added = []
    for row in second:
        if row['ref'] not in refs(first + added) and tokens(added + [row]) <= 600:
            added.append(row)
    kept = []
    for row in first:
        if tokens(kept + [row] + added) <= LIMIT:
            kept.append(row)
    return with_ids(kept + added)


def words(s):
    return set(re.findall(r'[^\W_]+', s.casefold())) - STOP


def pool(first, second):
    candidates = {}
    ranks = {}
    for rows in (first, second):
        for rank, row in enumerate(rows):
            ref = row['ref']
            passage = {k: row[k] for k in ('title', 'text', 'ref')}
            assert candidates.setdefault(ref, passage) == passage
            ranks[ref] = min(ranks.get(ref, rank), rank)
    return candidates, ranks


def joint(question, query, candidates, ranks):
    q = words(question)
    bridge = words(query) - q
    features = {r: (words(p['title']), words(p['title'] + ' ' + p['text']))
                for r, p in candidates.items()}
    rarity = Counter(w for _, body in features.values() for w in body)
    weights = {w: 1000 // (1 + rarity[w]) for w in q | bridge}
    selected, trace = [], []
    mentions, titled, linked = Counter(), set(), set()
    remaining = set(candidates)
    while remaining:
        proposals = []
        for ref in remaining:
            candidate = candidates[ref]
            cost = tokens([candidates[r] for r in selected] + [candidate])
            if cost > LIMIT:
                continue
            title, body = features[ref]
            value = 0
            for w in body & weights.keys():
                weight = weights[w] * (3 if w in q else 2)
                value += weight if mentions[w] == 0 else weight // 4 if mentions[w] == 1 else 0
            value += sum(weights[w] for w in (title & weights.keys()) - titled)
            links = set()
            for other in selected:
                t2, b2 = features[other]
                if (body & q and b2 & bridge) or (b2 & q and body & bridge):
                    links.update(bridge & body & b2 & (title | t2))
            credits = links - linked
            value += 750 * len(credits)
            key = (-value, ranks[ref], cost, candidate['title'], candidate['text'], hashlib.sha256(ref.encode()).hexdigest())
            proposals.append((key, ref, credits))
        if not proposals:
            break
        key, ref, credits = min(proposals)
        selected.append(ref)
        remaining.remove(ref)
        title, body = features[ref]
        mentions.update(body)
        titled.update(title)
        linked.update(credits)
        trace.append(dict(ref=ref, marginal_score=-key[0], best_native_rank=key[1]+1,
                          packed_tokens=key[2], new_bridge_terms=sorted(credits)))
    return with_ids([candidates[r] for r in selected]), trace


def choose(question, query, first, second):
    first, second = (
        [dict(title=p["title"], text=p["text"], ref=p["quote_uri"], id=i)
         for i, p in enumerate(rows)]
        for rows in (first, second)
    )
    if reservation(first, second) == first:
        rows, status = first, "reservation_no_op"
    else:
        candidates, ranks = pool(first, second)
        rows, _ = joint(question, query, candidates, ranks)
        status = "joint"
    return dict(status=status, refs=refs(rows), tokens=tokens(rows))
