# Releasing

1. Set the new version in `Cargo.toml` and run `cargo check` to update `Cargo.lock`.
2. Add a `<release>` at the top of the list in
   `assets/desktop/io.github.mstefanini.Rondine.metainfo.xml`.
3. Check that they agree: `python3 .github/scripts/check_version.py`
4. Merge to `main`, wait for the workflows to pass, then tag. Tags have no `v`:

       git tag -a 0.2.0 -m "Rondine 0.2.0"
       git push origin 0.2.0

The Packages workflow builds the Flatpak, AppImage, `.deb` and `.rpm` for x86_64 and
aarch64 and publishes them as a GitHub release. Only tags get the full optimisation of
`Cargo.toml`: packages from other runs are larger, and not meant for publishing.

## AUR

`packaging/aur/` builds from the source of a tag, so update it after the release:

    packaging/aur/update.sh 0.2.0
    cd packaging/aur && makepkg --cleanbuild --syncdeps

Commit the changed `PKGBUILD` and `.SRCINFO` here, then copy both to a clone of
`ssh://aur@aur.archlinux.org/rondine.git` and push its `master` branch. That needs an
[AUR account](https://wiki.archlinux.org/title/AUR_submission_guidelines) with your SSH
key.

## Flathub

The first submission has to be made by a person. Read Flathub's
[requirements](https://docs.flathub.org/docs/for-app-authors/requirements) and
[submission guide](https://docs.flathub.org/docs/for-app-authors/submission) first, in
particular these points:

- **The manifest must not contain AI-generated or AI-assisted content.**
  `packaging/flatpak/` was written with AI assistance, so don't submit or adapt it.
- **AI-generated code and documentation must be disclosed**, with the affected parts and
  approximate extent. Most of Rondine's initial code, documentation and packaging was
  written with AI.
- AI tools must not open the submission or write its commits, description or replies.
- Very new projects are generally not accepted, and applications that depend on host
  components are judged case by case. Rondine needs the NetBird service on the host.

### Automatic updates

Once Flathub has created `flathub/io.github.mstefanini.Rondine`, each release can open an
update pull request there. The workflow changes the `tag` and `commit` of the Rondine git
source, and regenerates `cargo-sources.json` if the repository has one. It never merges.

1. Make sure the git source in the Flathub manifest has `url`, `tag` and `commit`.
2. Create a token that can write to that repository and add it here as the Actions secret
   `FLATHUB_TOKEN`.
3. Add the Actions variable `FLATHUB_ENABLED` with the value `true`.

To run it for an existing release, start the "Flathub" workflow by hand with its tag.
