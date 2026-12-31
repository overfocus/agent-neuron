# Decision record 0048: the specification is version 1.0

**Status: Kevin asked for 1.0 and the end of the draft on 2026-12-31. How, below, is proposed and built on a branch, and waits for his yes.**

Until now the spec said it "may change in any way until it is called 1". [Decision 0029](0029-release-identity.md) left open when that would be.

## What was checked first

A stable version is a promise not to break files, so the question is whether anything known would have to. Read on 2026-12-31: the open issues, what Appendix B
leaves for later, and the decided but unbuilt [decision 0045](0045-a-link-for-when-a-call-fails.md) (a link for when a call fails). Each adds a field, a value or an event. One would break files if done
in the obvious way: confinement as the default. In 1.N it can only be an option.

## The decision

1. **The promise** is SPEC's opening: in every 1.N a valid file stays valid and means the same, a program that keeps to section 3 keeps working, and a trace stays
   readable. New things are added; anything else is version 2.
2. **Two exceptions**, each with a record and a changelog line: a rule that contradicts another, and a hole in confinement. Decision 0047's reviews found
   such holes three times, and a promise to keep them open would be a bad one.
3. **The file format moves with it.** `"1.0"` has exactly the fields of `"0.17"`. The next field is 1.1. The other way, a spec at 1.0 whose files say `"0.18"`, is one number too many to explain.
4. **Files from before keep working**, for all of 1.N: `0`, which most files say, and `"0.0"` to `"0.17"`. Nobody has to change a file. An engine from before 1.0 refuses `"1.0"`, so a file that must run there keeps its old version.
5. **The engine stays at 0.x.** Its commands, its messages, the desk and the peer wire are not in the promise and still change. Release numbers stopped following the
   format minor after v0.15.0 in any case. The first release that reads `"1.0"` would be v0.24.0.

## What it costs

- **One engine has ever been held to the whole text.** Two others were, before [decision 0023](0023-one-engine.md), for an earlier and smaller version. A second engine may still show a rule to be unclear, and correcting
  one that contradicts nothing is no longer free.
- **`claims` (0047) goes in days old.** It has fixtures and a review, and no real use yet.
- `0` stays valid and names no minor, so a file that says it can still meet an engine that lacks a field it uses.
