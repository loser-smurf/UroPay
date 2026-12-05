"""Checks local readings of money commands (ADR 0031); input from scripts/eval_local.sh.

Each line: phrase, expected parse («transfer 10 USDC -> Vitalik» | «swap 0.01 ETH -> USDC»),
and the JSON printed by `uropay intent --audio … --local-only`:
{"text": Apple's normalized text, "second": Vosk's normalized text or null, ...}.

The app accepts an amount only when it is in the text and the second reading heard it too or
heard no number at all (ADR 0031). So:
- pass:   the expected amount is in both, and a transfer names the contact;
- name:   the amount is right but the contact's name was not heard (Gemini may still match it);
- refuse: the readings share no amount: the app asks to repeat (safe, but a lost command);
- WRONG:  both readings share an amount that is not the expected one (unsafe).
"""

import json
import re
import sys
from decimal import Decimal, InvalidOperation

NAME_FORMS = ("vitalik", "виталик")
ONE_UNIT = re.compile(r"(^|\s)(a dollar|a buck|доллар|бакс)(\s|$)")


def amounts(text):
    """Every amount the words can mean, as the app's cross-check reads them."""
    words = text.split()
    found = set()
    for index, word in enumerate(words):
        if not re.fullmatch(r"\d+(\.\d+)?", word):
            continue
        try:
            value = Decimal(word)
        except InvalidOperation:
            continue
        following = words[index + 1] if index + 1 < len(words) else ""
        if following.startswith(("cent", "цент")):
            found.add(value / 100)
        else:
            found.add(value)
        if following.startswith(("dollar", "доллар", "buck", "бакс")) and index + 2 < len(words):
            cents = words[index + 2]
            if re.fullmatch(r"\d{1,2}", cents):
                found.add(value + Decimal(cents) / 100)
    if not found and ONE_UNIT.search(text):
        found.add(Decimal(1))
    return {value.normalize() for value in found}


def main(path):
    rows = []
    for line in open(path, encoding="utf-8"):
        phrase, expected, answer = (line.rstrip("\n").split("\t") + ["", ""])[:3]
        rows.append((phrase, expected, answer))
    counts = {"pass": 0, "name": 0, "refuse": 0, "WRONG": 0, "none": 0}
    notes = []
    for phrase, expected, answer in rows:
        first = expected.split(" | ")[0]
        match = re.match(r"(transfer|swap) ([\d.]+) (\w+)", first)
        try:
            heard = json.loads(answer)
        except json.JSONDecodeError:
            counts["none"] += 1
            notes.append(f"  none    {phrase}")
            continue
        text = heard.get("text") or ""
        second = heard.get("second")
        want = Decimal(match.group(2)).normalize()
        in_text = amounts(text)
        in_second = amounts(second) if second is not None else in_text
        # A second reading with no number does not contradict the text (ADR 0031).
        shared = in_text & in_second if in_second else in_text
        if want in shared:
            if match.group(1) == "transfer" and not any(form in text for form in NAME_FORMS):
                kind = "name"
            else:
                kind = "pass"
        elif shared:
            kind = "WRONG"
        else:
            kind = "refuse"
        counts[kind] += 1
        if kind != "pass":
            notes.append(f"  {kind:7} {phrase}\n          text:   {text}\n          second: {second}")
    for note in notes:
        print(note)
    total = len(rows)
    print(
        f"pass {counts['pass']}/{total} · name not heard {counts['name']} · "
        f"refused {counts['refuse']} · WRONG {counts['WRONG']} · no answer {counts['none']}"
    )


if __name__ == "__main__":
    main(sys.argv[1])
