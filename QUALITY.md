# Verification

Run focused cases first. Use the maintained labeled launcher, freshly pull
the Intel Debian 13 quality image and record the digest. Clean only labeled
project containers. Before pushing, run make lint static-analysis without
rewriting source. Fast checks run on pushes. Pull requests require make
quality once, make platform-verify on native Debian 13 amd64 and arm64
and make coverage on amd64. Require 100% production line and branch
coverage. Test-only code stays out of production totals.

Warnings are errors. Rustfmt, Clippy, Ruff and generated documentation
must pass. The repository contains no hand-written C or C++ code. Debian
12 is manual only. A release can package only a previously verified main
revision. Keep the controller selected until the separate integration,
withdrawal, restart and rollback gates pass.

Hosted AMD64 runs the workspace under instrumentation once. Hosted ARM64
runs the uninstrumented workspace once. The platform job checks packaging
on both; it does not rerun the full workspace from Debian build hooks or
repeat internal test names against the extracted executable. Its separate
optimized-package ABI test proves the SIP library mapped by the installed
executable is the exact qualified dependency. For a complete local AMD64
preflight run the strict coverage target and the package gates.
