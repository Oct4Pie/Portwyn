# Contributing

Thanks for helping. You don't need to write code.

## Ways to help

- **Say how a game runs.** Rate your sessions, or open a game report. See
  [Reporting a problem](docs/REPORTING_A_PROBLEM.md).
- **Share what worked.** Suggest settings and workarounds for a game; the
  [wiki](../../wiki) says how.
- **Answer questions** from other players. [Getting help](docs/GETTING_HELP.md)
  lists where they ask.
- **Fix the docs.** Every page on the website has an **Edit this page** link.
- **Write code.** [How it works](docs/HOW_IT_WORKS.md) explains the parts, and
  [Building from source](docs/BUILDING.md) covers setup and checks.

Everyone taking part follows the [Code of conduct](CODE_OF_CONDUCT.md).

## Code changes

For anything large, open an issue first so we can agree on the approach.

Describe the problem, the expected behavior and how you checked the change.
Keep changes focused. Include a regression test when it demonstrates a
meaningful failure.

Use plain, concise language in interface text. Keep technical diagnostics in
logs or an explicit Details control. Avoid changing saved games or personal
machine disks while testing.

## Documentation

`README.md`, the Markdown files at the top of `docs/`, `CONTRIBUTING.md`,
`SECURITY.md` and `CHANGELOG.md` are also published as a website,
[portwyn.app](https://portwyn.app), so keep links relative. Give each topic
one page and link to it from the others. Most of these pages are for players:
write them for someone who knows Steam but not Linux or graphics drivers, and
keep technical detail in [How it works](docs/HOW_IT_WORKS.md). Building,
releasing and profiling are developer pages.

## Developer Certificate of Origin

Contributions require the [Developer Certificate of Origin 1.1](https://developercertificate.org/).
Add a `Signed-off-by` trailer to each commit with your name and email address,
for example by committing with `git commit -s`. Signing off certifies that you
have the right to contribute the work under the applicable licence. It does
not replace copyright attribution or third-party licence requirements.

## Upstream changes

Check the owning project's current work and contribution rules before carrying
a local patch. Preserve source revisions, upstream links, attribution and patch
checksums. Reuse upstream fixes where practical.

Mesa requires disclosure trailers for machine-assisted changes and human-written
published text, and restricts changes to its Asahi drivers. FEX and DXMT prohibit
machine-written code contributions. Follow each project's current rules before
submitting anything. Automated tooling must not open upstream contributions or
post comments on behalf of this project.

## Performance changes

Measure a performance change in a running game with `scripts/portwyn-profile`,
following [Profiling Portwyn](docs/PROFILING_GUIDE.md). Include its `report.md`
for the runs before and after the change.

## Review

Document changes to public behavior and include the relevant checks in your
contribution. Never commit credentials, personal logs, game assets or generated
disk images. Review screenshots and logs for personal information before
sharing them.
