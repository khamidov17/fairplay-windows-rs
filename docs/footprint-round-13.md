# Round 13 Windows package measurements

The coordinator-supplied release-candidate report for checkpoint `bed02255873d49c9b5b652064eb801ce0d95308c`, run `47683438784`, records the following Windows-built version 0.10.0 artifacts:

| Artifact | Bytes | Under 20,000,000 bytes |
| --- | ---: | --- |
| FairPlay-Windows-Setup.exe | 13,297,226 | Yes |
| FairPlay-Windows.zip | 10,785,814 | Yes |
| FairPlay.Exam-0.10.0-full.nupkg | 13,070,665 | Yes |

The setup SHA-256 reported by CI is `7305b161bb5ed589c6c5f3fb673994e3c1e93ac0f18b86e863745b0d677c5252`; ZIP is `fdbe57f22fc2f8ea88284100e0f2d3edf15691d78dec669ea33f38b9880a96af`; full package is `6481b7bd44d4320794076be86fc356c49ed4510ae5facf0f5f7014fb4b640a15`.

These are coordinator-log measurements, not locally downloaded or rehashed artifacts. Packaging subsequently failed its strict native dependency audit with `expected an x64 PE image`. The same log records Velopack defaulting to x86 because `--runtime` was omitted. The size results therefore describe a failed candidate and do not establish acceptance of a corrected package, successful installation, updater migration, production configuration or a releasable app. The round-13 architecture correction must pass a new Windows packaging run and be remeasured. No equivalent C#/Rust production host RAM or installed-size measurements were supplied.
