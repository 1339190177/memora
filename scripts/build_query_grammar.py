"""Compile morphology from UD 2.16 training annotations. See QUERY-GRAMMAR.md."""
import argparse
import csv
import hashlib
import re
from collections import Counter, defaultdict
from pathlib import Path

import snowballstemmer

from build_code_dictionary import SOURCE

TRAINING = {
    "en_ewt-ud-train": "3fb78e2b55482c8ee00caa653af436c88c9e5bc9a73ce26e4ae3ddc79d2b7e7b",
    "zh_gsdsimp-ud-train": "9074cc5dc86dc2a65d8c135a7feac97170321e4f73e629ef261f6b9fabd358da",
}


def observations(stream, lexical=False):
    for line in stream:
        if line.startswith("#") or not line.strip():
            continue
        index, word, _, pos, xpos, features, _, dep, _, _ = line.rstrip("\n").split("\t")
        if not index.isdecimal() or "Typo=Yes" in features:
            continue
        if lexical:
            if word.isalpha():
                # Keep lexical uses in the denominator, including ambiguous
                # function words such as English modal verbs used as nouns.
                question = xpos.startswith("W") or "PronType=Int" in features
                grammatical = (pos in {"AUX", "CCONJ", "DET"}
                               or dep in {"case", "mark", "mark:rel"} or question)
                yield word.lower(), grammatical, question
            continue
        if "Polarity=Neg" in features or "PronType=Neg" in features:
            tag = "neg"
        elif xpos.startswith("W") or "PronType=Int" in features:
            tag = "wh-det" if dep == "det" or xpos == "WDT" else "wh"
        elif xpos == "DEC" or dep == "mark:rel":
            tag = "relative"
        elif dep == "aux:pass":
            tag = "passive"
        elif xpos == "SFN" and pos == "PART":
            tag = "nominalizer"
        elif pos == "ADP" and dep == "case":
            tag = "adp"
        elif dep == "clf":
            tag = "clf"
        elif pos == "CCONJ":
            tag = "cc"
        elif pos == "AUX":
            tag = "aux"
        else:
            tag = "_"
        yield word.lower(), tag


def forms(dictionary, counts, tags):
    # Canonical graph concepts, no request templates or hand-written aliases.
    labels = {"callee", "caller", "call", "test", "implementation", "definition", "impact"}
    english = snowballstemmer.stemmer("english")
    roots = {english.stemWord(label): label for label in sorted(labels)
             if english.stemWord(english.stemWord(label)) == english.stemWord(label)}
    plurals = Counter()
    if hashlib.sha256(dictionary.read_bytes()).hexdigest() != SOURCE:
        raise ValueError("Unexpected ECDICT revision")
    voice = {}
    compounds = defaultdict(dict)
    with dictionary.open(encoding="utf8", newline="") as stream:
        for row in csv.DictReader(stream):
            lemma = row["word"]
            # An adposition is privative only when a dictionary sense
            # defines it through an annotated negative particle.
            if tags.get(lemma) == "adp":
                for sense in row["definition"].split(r"\n"):
                    head = re.match(r"prep\. ([a-z]+)\b", sense.lower())
                    if head and tags.get(head[1]) == "neg":
                        yield lemma, "neg"
                        break
            if lemma == "call":
                voice = {part[2:]: part[0] for part in row["exchange"].split("/")
                         if part.startswith(("d:", "i:"))}
            verb, _, obj = lemma.partition(" ")
            if obj and verb in voice and row["translation"].startswith("[计]"):
                compounds[obj][voice[verb]] = re.findall("[一-鿿]+", row["translation"])
            if lemma in labels:
                for part in row["exchange"].split("/"):
                    if part.startswith("s:" + lemma):
                        plurals[part[2 + len(lemma):]] += 1
            label = lemma if lemma in labels else roots.get(lemma)
            if lemma not in labels and not row["exchange"]:
                continue
            if label is None:
                continue
            yield lemma, label
            for form in row["exchange"].split("/"):
                _, _, word = form.partition(":")
                if word.isalpha():
                    yield word, label
            if lemma != label:
                continue
            # Prefer explicit computing glosses. With no computing sense,
            # use the most frequent noun translation in the training corpus.
            tech, noun = [], []
            for line in row["translation"].split(r"\n"):
                if line.startswith(("[计]", "n.")):
                    words = re.findall("[一-鿿]+", line.split(" ", 1)[-1])
                    if line.startswith("[计]"):
                        tech.extend(words[:1])
                        tech.extend(w for w in words[1:] if counts.get(w))
                    else:
                        noun.extend(words)
            if tech and (not any(w in counts for w in noun) or any(w in counts for w in tech)):
                for word in tech:
                    yield word, label
            elif noun:
                word = max(noun, key=lambda w: sum(counts.get(w, {}).values()))
                if word in counts:
                    yield word, label


    if plurals:
        suffix = plurals.most_common(1)[0][0]
        for label in sorted(labels):
            yield label + suffix, label
    # Align participle pairs with a shared object. Keep the nominal head
    # when the passive differs only by a corpus-attested voice marker.
    bases = [w for w, label in tags.items() if label == "call" and not w.isascii()]
    for pair in compounds.values():
        for active in pair.get("i", []):
            if any(tags.get(other.removesuffix(active)) == "passive"
                   for other in pair.get("d", []) if other.endswith(active)):
                for base in bases:
                    if active.startswith(base) and active != base:
                        for synonym in bases:
                            yield synonym + active[len(base):], "caller"


def source_forms(dictionary, counts):
    # Only path conventions and the names of their roles are inputs.
    # Learn the singular forms from plural directory entries, and inflect
    # those nouns using the same dictionary as the graph concepts.
    rules = Path(__file__).resolve().parents[1] / "crates/code/data/source-roles.tsv"
    roles = {}
    for line in rules.read_text(encoding="utf8").splitlines():
        label, *patterns = line.split("\t")
        roles[label] = label
        for pattern in patterns:
            if pattern.endswith("/"):
                roles[pattern[:-1].strip("_")] = label
    entries = {}
    technical = []
    with dictionary.open(encoding="utf8", newline="") as stream:
        for row in csv.DictReader(stream):
            word = row["word"]
            if not word.isascii() or not word.isalpha() or not word.islower():
                continue
            exchange = dict(item.split(":", 1) for item in row["exchange"].split("/") if ":" in item)
            if word in roles or exchange.get("s") in roles:
                entries[word] = row
                if exchange.get("1", "").startswith("s") and "0" in exchange:
                    roles[exchange["0"]] = roles[word]
                if exchange.get("s") in roles:
                    roles[word] = roles[exchange["s"]]
                if "s" in exchange:
                    roles[exchange["s"]] = roles[word]
            if "[计]" in row["translation"]:
                technical.append(row)
    yield from roles.items()

    def glosses(row, prefix):
        for line in row["translation"].split(r"\n"):
            if line.startswith(prefix):
                yield from re.findall("[一-鿿]{2,}", line[len(prefix):])

    for word, row in entries.items():
        role = roles[word]
        nouns = set(glosses(row, "n. "))
        computing = list(glosses(row, "[计] "))
        if word == role and not computing:
            # Dictionary compounds can have a shared head even when the
            # modifier is not itself a role. Require a UD-attested head.
            for phrase in glosses(row, ""):
                for i in range(2, len(phrase) - 1):
                    if phrase[:i] in counts and phrase[i:] in counts:
                        yield phrase[i:], role
        if "0:" in row["exchange"]:
            # An inflected noun's gloss precedes the parenthetic base.
            head = re.match(r"n\. ([一-鿿]{2,})[（(]", row["translation"])
            if head and head[1] in counts:
                yield head[1], role
        elif nouns and not computing:
            for other in technical:
                # A computing sense of a related noun needs two independent
                # links: a shared translation and the noun in its definition.
                if (word in other["definition"].split()
                        and nouns.intersection(glosses(other, "n. "))):
                    sense = next(glosses(other, "[计] "), None)
                    if sense and sense not in nouns:
                        yield sense, role
        for gloss in computing:
            if gloss not in nouns:
                yield gloss, role


def task_roles(dictionary, counts):
    """Align the task modes and their evidence types through ECDICT senses."""
    if hashlib.sha256(dictionary.read_bytes()).hexdigest() != SOURCE:
        raise ValueError("Unexpected ECDICT revision")
    modes = {"why": "why", "history": "why", "should": "should", "rule": "should"}
    nouns = {}
    roles = defaultdict(set)
    with dictionary.open(encoding="utf8", newline="") as stream:
        for row in csv.DictReader(stream):
            word = row["word"]
            if word not in modes and word not in counts:
                continue
            for line in row["translation"].split(r"\n"):
                pos, _, sense = line.partition(" ")
                glosses = re.findall("[一-鿿]+", sense)
                if not glosses or pos not in ("n.", "aux.", "adv."):
                    continue
                if pos == "n.":
                    plurals = [x[2:] for x in row["exchange"].split("/") if x.startswith("s:")]
                    nouns[word] = (glosses, plurals)
                if word in modes:
                    roles[word].add(modes[word])
                    roles[glosses[0]].add(modes[word])
    # Require reciprocal agreement on the primary gloss. Sharing only
    # secondary senses can turn unrelated nouns into routing signals.
    for label, mode in modes.items():
        if label not in nouns:
            continue
        senses, _ = nouns[label]
        for word, (glosses, plurals) in nouns.items():
            if senses[0] in glosses and glosses[0] in senses:
                for form in [word, *plurals]:
                    if form.isalpha():
                        roles[form].add(mode)
                roles[glosses[0]].add(mode)
    for word, labels in sorted(roles.items()):
        if len(labels) == 1:
            print(word, next(iter(labels)), sep="\t")


def generate(folder, dictionary, lexical=False, tasks=False):
    counts = defaultdict(Counter)
    function_words = set()
    for name, digest in TRAINING.items():
        path = folder / (name + ".conllu")
        if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            raise ValueError(f"Unexpected revision of {name}")
        with path.open(encoding="utf8") as stream:
            if lexical:
                # Compare within each language. Require an above-average
                # count among majority function words, or a majority of
                # interrogative uses even for infrequent surface forms.
                uses = defaultdict(Counter)
                questions = Counter()
                for word, grammatical, question in observations(stream, lexical=True):
                    uses[word][grammatical] += 1
                    questions[word] += question
                majority = {word: c[True] for word, c in uses.items() if c[True] > c[False]}
                total = sum(majority.values())
                for word, n in majority.items():
                    if n * len(majority) > total or 2 * questions[word] > sum(uses[word].values()):
                        function_words.add(word)
                continue
            for word, tag in observations(stream):
                counts[word][tag] += 1
    if lexical:
        for word in sorted(function_words):
            print(word)
        return
    if tasks:
        return task_roles(dictionary, counts)
    tags = {}
    for word, count in sorted(counts.items()):
        tag, n = count.most_common(1)[0]
        # Only an unambiguous majority supplies a grammatical cue.
        if tag != "_" and n > sum(count.values()) - n and (n > 1 or tag.startswith("wh")):
            tags[word] = tag
    for word, tag in forms(dictionary, counts, tags):
        tags[word] = tag
    inferred = defaultdict(set)
    for word, label in source_forms(dictionary, counts):
        inferred[word].add(label)
    for word, labels in inferred.items():
        if len(labels) == 1:
            tags.setdefault(word, next(iter(labels)))
    for word, tag in sorted(tags.items()):
        print(word, tag, sep="\t")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("dictionary", type=Path)
    output = parser.add_mutually_exclusive_group()
    output.add_argument("--function-words", action="store_true")
    output.add_argument("--task-roles", action="store_true")
    args = parser.parse_args()
    generate(args.folder, args.dictionary, args.function_words, args.task_roles)
