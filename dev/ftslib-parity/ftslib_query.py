"""The engine's `terms` (words + flags) of a parity query typed in FtsLib's syntax.

The engine reads no query string (C ABI 48), so every script that sends a parity query builds its
words here. The rules are dev/ftslib-query-syntax/query.rs's: words cut on spaces, `a | b` = one
slot, `word~N` (N at most 2), `%word` / `word%`, `*` / `?`. A paired reading `(X) [Y]` must be reduced first
(se_reduce_paired_readings); a quoted phrase is refused."""


def _word(raw):
    text = raw.strip("%")
    word = {"text": text}
    if "*" in raw or "?" in raw:
        return dict(word, wildcard=text)
    head, tilde, k = text.rpartition("~")
    if tilde and (k == "" or k in "123456789"):
        return {"text": head, "fuzzy_distance": min(int(k or 1), 2)}
    if text != raw:
        word["ftslib_grammar"] = {"prefixes": raw.startswith("%"), "suffixes": raw.endswith("%")}
    return word


def terms(query):
    if query.startswith('"') or ' "' in query or '" ' in query or "(" in query:
        raise ValueError("a quoted phrase or a paired reading: not translated")
    out, piped = [], False
    for raw in query.replace("|", " | ").split():
        if raw == "|":
            piped = bool(out)
        elif piped:
            out[-1].setdefault("alternatives", []).append(_word(raw))
            piped = False
        else:
            out.append(_word(raw))
    return out
