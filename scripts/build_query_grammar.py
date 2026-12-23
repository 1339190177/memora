"""Compile morphology from UD 2.16 training annotations. See QUERY-GRAMMAR.md."""
import argparse
import csv
import hashlib
import json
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


TASK_SOURCES = {
    "moby.txt": "63fcdcec2efe34414825945c7837f4381c7df7344ae34fdf1e8368eda19d59f3",
    "cedict.json": "fd2ce0ba7901dbe29a9694d0b702628fee064499d49685dfa5c667f14766eef5",
    "pep-0008.rst": "6028935c6cb2c674d5f4d512c7ba6ce2923713b1c47ce1a78adc690db817fc5d",
    "pep-0387.rst": "51598886c43180a83c37350f46e93feecc91d090e41c7ce2f2b8f2106e388d5a",
    "git-bisect-lk2009.adoc": "ab9c0bbd9d11af60e7de0d87e964082fc7808a5fa263047fad041dfcea54fec7",
    "reporting-regressions.rst": "49e0a5e1dc9b045cb4879d3cd60d347cc00c3202e270ec01c254fb0fc1e72f19",
}


def history_forms(texts, participles):
    """Find common heading vocabulary and commit-associated participles."""
    for text in texts:
        heading = re.search(r"^([^\n]+)\n[=+]+$", text, re.M)[1]
        nouns = set(re.findall("[a-z]+", heading.lower()))
        verbs = set()
        for sentence in re.split(r"[.?!]", text.lower()):
            words = set(re.findall("[a-z]+", sentence))
            if "commit" in words or "commits" in words:
                verbs.update(words & participles)
        yield nouns, verbs


def task_roles(folder, dictionary, counts, sources):
    if hashlib.sha256(dictionary.read_bytes()).hexdigest() != SOURCE:
        raise ValueError("Unexpected ECDICT revision")
    for name, digest in TASK_SOURCES.items():
        if hashlib.sha256((sources / name).read_bytes()).hexdigest() != digest:
            raise ValueError(f"Unexpected revision of {name}")
    pos = defaultdict(Counter)
    with (folder / "en_ewt-ud-train.conllu").open(encoding="utf8") as stream:
        for line in stream:
            fields = line.split("\t")
            if fields[0].isdecimal():
                pos[fields[1].lower()][fields[4]] += 1
    docs = [(sources / name).read_text(encoding="utf8")
            for name in TASK_SOURCES if not name.startswith("pep-") and name.endswith((".adoc", ".rst"))]
    participles = {
        word for word, tags in pos.items()
        if tags["VBN"] and 2 * (tags["VBD"] + tags["VBN"]) > sum(tags.values())
    }
    headings, actions = zip(*history_forms(docs, participles))
    topics = set.intersection(*headings)
    roles = defaultdict(set)
    for verb in set.intersection(*actions):
        roles[verb].add(("why", "verb"))

    modes = {"why": "why", "history": "why", "should": "should", "rule": "should"}
    reverse = defaultdict(set)
    for _, word, _, senses, *_ in json.loads((sources / "cedict.json").read_bytes())["all"]:
        for sense in [senses] if isinstance(senses, str) else senses:
            reverse[word].update(t.strip().rstrip("?") for t in sense.split(";"))

    nouns = {}
    modals = {}
    with dictionary.open(encoding="utf8") as stream:
        for row in csv.DictReader(stream):
            word = row["word"]
            if word not in modes and word not in counts and not topics.intersection(
                    x[2:] for x in row["exchange"].split("/") if x.startswith("s:")):
                continue
            sense = {}
            for line in row["translation"].split(r"\n"):
                tag, _, meaning = line.partition(" ")
                glosses = re.findall("[一-鿿]+", meaning)
                if glosses:
                    sense[tag] = glosses
            if word in modes:
                role = modes[word]
                kind = "noun" if "n." in sense and "adv." not in sense else "cue"
                roles[word].add((role, kind))
                for tag in ("adv.", "aux.", "n."):
                    if tag in sense:
                        roles[sense[tag][0]].add((role, "noun" if tag == "n." else "cue"))
            if "aux." in sense and counts[word]["aux"]:
                modals[word] = sense["aux."][0]
            if "n." in sense and "0:" not in row["exchange"]:
                plurals = [x[2:] for x in row["exchange"].split("/") if x.startswith("s:")]
                nouns[word] = sense["n."], plurals, sense.get("[计]", []), row["exchange"]

    def noun(word, role, gloss):
        roles[word].add((role, "noun"))
        roles[gloss].add((role, "noun"))
        for form in nouns[word][1]:
            if form.isalpha():
                roles[form].add((role, "plural"))

    for word, (glosses, plurals, technical, _) in nouns.items():
        if topics.intersection(plurals) and technical:
            noun(word, "why", technical[0])
        for label, mode in modes.items():
            if label in nouns:
                senses = nouns[label][0]
                if senses[0] in glosses and glosses[0] in senses:
                    noun(word, mode, glosses[0])

    # Propagate only within the same grammatical role. An auxiliary can
    # join through a common Chinese sense with the canonical modal.
    for word, translation in modals.items():
        if word in reverse[modals["should"]]:
            roles[word].add(("should", "cue"))
            roles[translation].add(("should", "cue"))
    normative = {word for word in nouns if ("should", "noun") in roles.get(word, ())}
    for word, translations in reverse.items():
        if len(word) < 2:
            continue
        if translations == {"why"}:
            roles[word].add(("why", "cue"))
        if "should" in translations and translations <= reverse[modals["should"]]:
            roles[word].add(("should", "cue"))
        if len(translations & normative) > 1:
            roles[word].add(("should", "noun"))

    # A guideline heading is evidence only if a noun also has a
    # reversible translation or a computing sense shared with the noun.
    titles = set()
    for name in TASK_SOURCES:
        if name.startswith("pep-"):
            text = (sources / name).read_text(encoding="utf8")
            for line in re.findall(r"^([^\n]+)\n[=\-~]+$", text, re.M):
                titles.update(re.findall("[a-z]+", line.lower()))
    synonyms = set()
    with (sources / "moby.txt").open(encoding="latin1") as stream:
        for line in stream:
            word, _, others = line.rstrip().partition(",")
            if word in nouns and normative.issubset(others.split(",")):
                synonyms.add(word)
    for word in synonyms:
        glosses, plurals, technical, exchange = nouns[word]
        if not titles.intersection([word, *plurals]) or not plurals or "/" in exchange:
            continue
        if not pos[word] or pos[word].most_common(1)[0][0] != "NN":
            continue
        if technical and technical[0] in glosses:
            noun(word, "should", technical[0])
        elif reverse[glosses[0]] == {word} and any(pos[p]["NNS"] for p in plurals):
            noun(word, "should", glosses[0])
    for word, labels in sorted(roles.items()):
        if len({role for role, _ in labels}) == 1:
            # The seed's grammatical use wins over an additional noun sense.
            role, kind = min(labels, key=lambda pair: (pair[1] != "cue", pair))
            print(word, role, kind, sep="\t")


def finite_verbs(folder):
    # A finite verb can follow a subject noun without an intervening
    # preposition. Exclude ambiguous forms with majority non-finite uses.
    uses = defaultdict(Counter)
    for name, digest in TRAINING.items():
        path = folder / (name + ".conllu")
        if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            raise ValueError(f"Unexpected revision of {name}")
        for line in path.read_text(encoding="utf8").splitlines():
            fields = line.split("\t")
            if fields[0].isdecimal() and fields[1].isalpha():
                uses[fields[1].lower()]["VerbForm=Fin" in fields[5]] += 1
    for form, counts in sorted(uses.items()):
        if counts[True] > counts[False] and counts[True] > 1:
            print(form)


def generate(folder, dictionary, lexical=False, tasks=None):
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
        return task_roles(folder, dictionary, counts, tasks)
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
    output.add_argument("--task-roles", type=Path, metavar="SOURCE_DIR")
    output.add_argument("--finite-verbs", action="store_true")
    args = parser.parse_args()
    if args.finite_verbs:
        finite_verbs(args.folder)
    else:
        generate(args.folder, args.dictionary, args.function_words, args.task_roles)
