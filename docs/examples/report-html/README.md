# HTML evidence explorer

`report.html` is the issue #116 self-contained evidence explorer rendered from
the bundled `nasca demo` workspace. It is one offline HTML document: inline
CSS and vanilla JavaScript, data embedded as escaped JSON, and no external
scripts, stylesheets, fonts, images, or network requests.

## Files

- `report.html` - `nasca report --html report.html` in the kept demo workspace

## Commands

```bash
TMPDIR=.scratch/tmp nasca demo --keep
cd <kept workspace>/repo
nasca report --html report.html
```

Open `report.html` in any browser (no server needed). The evidence table can
be searched and filtered by grade, element kind, task, and status; column
headers sort; **Details** opens the explain-style panel for one element (stored
citation and snippet, dependencies, probe runs, `$ref` navigation, drops,
findings, requeue chain, and completeness rows).

## Caveats

- The workspace pin and probe timestamps are the demo run's real values, not
  placeholders.
- `nasca report --html` is deterministic for the same workspace: re-running it
  against the kept workspace produces byte-identical HTML.
- This is the bundled demo workspace, not the Kindread benchmark: the Kindread
  workspace with its submitted drafts was not retained, so its full report
  cannot be reproduced here.
