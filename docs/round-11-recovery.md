# Round 11 restoration review

Reviewed hidden-window/taskbar journal cleanup and the restore-only/watchdog completion checks in fp-lockdown. The inherited implementation silently deleted malformed hidden-window JSON. It also used raw file deletion after restoration, and in-memory partial restoration could replace journal bytes that no longer matched that instance's record.

Malformed hidden-window evidence now remains pending. In-memory cleanup compares the serialized owned record; successful cleanup removes only matching evidence, while partial restoration only persists when the current bytes still match. Crash restoration and taskbar restoration use the identified journal deletion adapter, which checks file identity and bytes on Windows. Taskbar evidence is read with a 4 KiB bound before effects.

Independent review identified another false-clean path: filesystem existence checks follow links, so a dangling journal link could be refused by the journal reader and then reported absent by the restorer. All shell recovery completion checks now use no-follow metadata and regard only NotFound as absence. Other errors or any remaining entry keep recovery pending.

Regressions cover changed journals during both successful and refused window restoration, malformed evidence keeping the whole restore outcome unclean, oversized taskbar evidence, and dangling shell-journal links. The Unix link regression executes on the host. A Windows junction regression covers both taskbar and hidden-window filenames without requiring symbolic-link privilege; it is compiled here and awaits real Windows CI.

This is not a claim of complete protection against hostile same-user filesystem replacement between path operations. Cooperating recovery processes still depend on the application lease and existing restoration ownership checks. The source-compatible legacy bare-handle format remains supported; physical window identity, desktop behavior and crash restoration need Windows acceptance. Consolidated executed checks are recorded in validation-round-11.md.
