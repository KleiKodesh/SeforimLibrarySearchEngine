# Contributing

Folders (binding for every contributor, person or agent):

- `engine/`: generic core only (full-text engine, C ABI, thin C# and Dart APIs, and
  SeforimSemanticSearch in its own folders).
- `otzaria/`: anything only Otzaria uses.
- `kitveihakodesh/`: anything only Kitvei HaKodesh uses.

App-specific work goes only in its app's folder. Nothing app-specific in `engine/`. No semantic code
mixed into the core full-text files. Unsure which folder? Ask the maintainer before writing.

Never edit the SeforimSemanticSearch submodule from here; changes go to its own repository.

README.md stays short, in the style of the SeforimSemanticSearch README (how it works + roadmap checklist). The commit
that finishes a roadmap item updates its mark; details go in DETAILS.md.
