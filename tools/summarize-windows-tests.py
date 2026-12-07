import argparse
import re
from pathlib import Path


ANSI = re.compile(r"\x1b\[[0-?]*[ -/]*[@-~]")


def summarize(log):
    target = "workspace"
    failures = []
    active = None
    errors = []
    for raw in log.splitlines():
        line = ANSI.sub("", raw).strip()
        if line.startswith(("Running ", "Doc-tests ")):
            target = line
            active = None
        if line.startswith("---- ") and line.endswith(" ----"):
            active = [target, line, [], False, []]
            failures.append(active)
            continue
        if line.startswith("test result:") or line == "failures:":
            active = None
        if active is not None and line:
            for marker in ("private profile ", "FairPlay failed at ", "WebView2 shutdown exceeded ", "Screen-check engine failed:", "Browser pane creation failed:", "Browser controller failed:", "Browser pane initialization failed:", "Browser initial navigation failed:", "Browser navigation-start handler failed:"):
                if marker in line:
                    active[4].append(line[line.index(marker):][:220])
                    active[4] = active[4][:2] + active[4][-2:] if len(active[4]) > 4 else active[4]
                    break
            if "panicked at" in line and not active[3]:
                active[2].clear()
                active[3] = True
            if len(active[2]) < 12:
                active[2].append(line[:1000])
        if line.startswith("error:") or "process didn't exit successfully" in line:
            errors.append((target[:1000], line[:1000]))
    output = ["Windows test failure digest (full evidence: windows-tests.log)"]
    if not failures and not errors:
        output.append("No failure diagnostics found; consult the Cargo exit status and full log.")
    grouped = {}
    for failure in failures:
        grouped.setdefault(failure[0], []).append(failure)
    selected = []
    depth = 0
    while len(selected) < min(len(failures), 56):
        for items in grouped.values():
            if depth < len(items) and len(selected) < 56:
                selected.append(items[depth])
        depth += 1
    native_details = []
    for target, title, details, _, diagnostics in selected:
        useful = []
        for detail in details:
            if detail == "stack backtrace:":
                break
            useful.append(detail)
        context = []
        if useful and "panicked at" in useful[0]:
            context.append(useful.pop(0)[:400])
        header = " | ".join([title[:297], *context, target[:297]])[:1000]
        output.extend([header, " | ".join(useful)[:1000]])
        for diagnostic in diagnostics:
            native_details.append(f"Native: {title[5:-5][:65]} | {diagnostic}"[:300])
    if len(failures) > len(selected):
        output.append(f"{len(failures) - len(selected)} additional failures are in the full log.")
    output.extend(dict.fromkeys(native_details[-12:]))
    for target, error in dict.fromkeys(errors[-12:]):
        output.extend([target, error])
    return "\n".join(output) + "\n"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("log", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    result = summarize(args.log.read_text(encoding="utf-8-sig", errors="replace"))
    args.output.write_text(result, encoding="utf-8")
    print(result, end="")


if __name__ == "__main__":
    main()
