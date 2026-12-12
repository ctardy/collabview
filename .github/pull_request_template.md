## Summary

<!-- What does this pull request change, and why? Link the issue: "Closes #123". -->

## Requirements concerned

<!-- Identifiers from colab-dashboard/specs/ (EXF-…, ENF-…). If the specification does not cover the change yet, say so and propose the requirement. -->

-

## Tests

<!-- Tests are named after the requirement they prove and were seen red before the code. -->

- [ ] New or changed tests are named after their requirement (`exf_xxx_nnn_*`, `enf_xxx_nnn_*`).
- [ ] I saw each new test fail for the expected reason before writing the code.
- [ ] The full [local verification](https://github.com/ctardy/collabview/blob/main/CONTRIBUTING.md#local-verification) passes (GitHub Actions is disabled on this repository).

<!-- Optional: paste the end of the output of the commands you ran. -->

## Documentation

- [ ] Specification, README or other documentation updated, or not needed (explain why).
- [ ] `CHANGELOG.md` updated under "Unreleased" for a user-visible change.

## Checklist

- [ ] Every commit is signed off (`git commit -s`, [DCO](https://github.com/ctardy/collabview/blob/main/CONTRIBUTING.md#developer-certificate-of-origin-dco)).
- [ ] No secret, token, personal path or personal data in the code, tests, logs or documentation.
- [ ] No swallowed error, no `unwrap`/`expect` outside tests, no `unsafe`.
