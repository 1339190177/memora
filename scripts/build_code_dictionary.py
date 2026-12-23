"""Build the embedded lookup table from a pinned ECDICT checkout. No project inputs."""
import argparse
import csv
import hashlib
import re
import unicodedata
from collections import defaultdict
from pathlib import Path

# https://github.com/skywind3000/ECDICT/tree/bc015ed2e24a7abef49fc6dbbb7fe32c1dadaf8b
SOURCE = "1a6947e04785db63613a92e14903cdae7954f7e84860b10e68e5c7cbb3f9c3cf"


def digits(rows):
    """Map frequent English lemmas through Unicode numeric annotations."""
    entries = {}
    for row in rows:
        word = row["word"]
        if not re.fullmatch("[a-z]+", word) or not int(row["bnc"] or 0):
            continue
        for line in row["translation"].split(r"\n"):
            match = re.match(r"^(num\.|\[计\]) ([一-鿿])(?:,|$)", line)
            if not match:
                continue
            tag, glyph = match.groups()
            number = unicodedata.numeric(glyph, None)
            if number is None or not number.is_integer() or not 0 <= number < 10:
                continue
            rank = (tag != "num.", int(row["bnc"]), word, glyph)
            entries[int(number)] = min(rank, entries.get(int(number), rank))
    if len(entries) != 10:
        raise ValueError("Incomplete decimal digit coverage")
    for n, (_, _, word, glyph) in sorted(entries.items()):
        print(n, word, glyph, sep="\t")


def generate(source, *, digit_table=False):
    if hashlib.sha256(source.read_bytes()).hexdigest() != SOURCE:
        raise ValueError("unexpected ecdict.csv revision")
    senses = defaultdict(dict)
    compounds = defaultdict(set)
    with source.open(encoding="utf-8", newline="") as stream:
        if digit_table:
            return digits(csv.DictReader(stream))
        for row in csv.DictReader(stream):
            word = row["word"]
            # Learn shared heads from independent computing compounds. Require
            # multiple distinct modifiers in both languages before adding a gloss.
            if re.fullmatch(r"[a-z-]+ [a-z]{3,24}", word):
                modifier, head = word.split()
                for phrase in re.findall(r"\[计\]\s*([一-鿿]{3,12})", row["translation"]):
                    for n in range(2, min(9, len(phrase))):
                        compounds[phrase[-n:], head].add((modifier, phrase[:-n]))
            if not re.fullmatch("[a-z]{2,24}", word):
                continue
            frequency = min(int(row[key] or 0) or 10**6 for key in ("bnc", "frq"))
            for line in row["translation"].split(r"\n"):
                computing = line.startswith("[计]")
                if not computing and (frequency > 20000 or line.startswith("[")):
                    continue
                line = re.sub(r"^(?:\[计\]|[a-z]+\.)\s*", "", line)
                for pos, term in enumerate(re.split(r"[,，;；]\s*", line)):
                    if re.fullmatch("[一-鿿]{2,8}", term):
                        rank = (not computing, pos, frequency, word)
                        senses[term][word] = min(rank, senses[term].get(word, rank))
    for (term, head), examples in compounds.items():
        support = min(len(set(column)) for column in zip(*examples))
        if support >= 3:
            senses[term].setdefault(head, (False, 1, -support, head))
    for term, words in sorted(senses.items()):
        print(term, *sorted(words, key=words.get)[:2], sep="\t")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("--digits", action="store_true")
    args = parser.parse_args()
    generate(args.source, digit_table=args.digits)
