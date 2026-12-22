# Governance

beacon has one maintainer, Anshuman Singh ([@IND-Anshuman](https://github.com/IND-Anshuman)).
This file says how decisions get made and what happens if the project stops
being maintained.

## How decisions are made

- The maintainer decides what is merged, what ships and when.
- Changes happen in the open: through pull requests and issues on GitHub.
  Anyone can propose a change; [CONTRIBUTING.md](CONTRIBUTING.md) says how.
- The compatibility rules in
  [docs/determinism_guarantees.md](docs/determinism_guarantees.md) bind the
  maintainer too. A change to the output of any block for any input is listed
  under "Behaviour changes" in the [changelog](CHANGELOG.md), with the class of
  input it affects, or it does not ship.
- Releases follow [docs/releasing.md](docs/releasing.md). Every release is
  built and published by the release workflow from a GitHub Release, with
  trusted publishing and no stored registry tokens.

## If the maintainer stops

If the repository has had no commits, releases or replies from the maintainer
for 6 months, it is treated as unmaintained. The maintainer, or failing that
anyone who notices, may archive the repository on GitHub, and the README will
say so at the top. Archiving does not remove anything already published: every
released version stays on PyPI, npm and crates.io, and the code stays under the
[MIT licence](LICENSE), so anyone can fork it.

A fork is welcome. If someone wants to take over the project's name and
registry packages instead, they can open an issue, and the maintainer will
decide whether to hand over the repository and the PyPI, npm and crates.io
projects.

## Security

Report vulnerabilities privately, as described in [SECURITY.md](SECURITY.md).
