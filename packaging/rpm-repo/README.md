# aka-rider/rpm

The signed dnf repository for [Vuho](https://github.com/aka-rider/vuho), served by GitHub Pages from `main`.

> **Draft location.** This directory lives under `packaging/rpm-repo/` in the vuho repository only until
> `aka-rider/rpm` exists. Move its contents (including the hidden `.github/` and `.nojekyll`) to the root of
> that repository, then delete the directory from vuho. Nothing here runs from inside vuho.

## Layout

| Path | What |
|---|---|
| `fedora/44/x86_64/` | RPMs, `repodata/` and the detached `repodata/repomd.xml.asc`; written only by `release-vuho.yml` |
| `vuho.repo` | the file users give to `dnf config-manager addrepo` (`gpgcheck=1`, `repo_gpgcheck=1`) |
| `RPM-GPG-KEY-vuho` | the public signing key, served at `https://aka-rider.github.io/rpm/RPM-GPG-KEY-vuho` |
| `index.html` | the Pages landing page |
| `.github/workflows/release-vuho.yml` | download, sign, `createrepo_c --update`, verify, commit |

Old RPMs stay: `createrepo_c --update` adds the new one to the existing metadata, so every released version
remains installable. Each RPM adds tens of MB to the repository; Pages caps a site at 1 GB, so prune
`fedora/44/x86_64/` and re-run `createrepo_c --update` once that gets close.

## One-time setup

1. Create the repository and turn on Pages from `main` (root):

   ```sh
   gh repo create aka-rider/rpm --public --description "Signed dnf repository for Vuho"
   # after the first push of this directory's contents:
   gh api -X POST repos/aka-rider/rpm/pages -f 'source[branch]=main' -f 'source[path]=/'
   ```

2. Generate the signing key (RSA 4096 for the widest rpm/dnf compatibility; the passphrase goes into your
   password manager, then into the secret below). The key exists only in this repository's secrets and in your backup:

   ```sh
   gpg --quick-gen-key "Vuho RPM Repository <github@iurii.net>" rsa4096 sign 5y
   FPR=$(gpg --list-secret-keys --with-colons "Vuho RPM Repository" | awk -F: '/^fpr:/ {print $10; exit}')
   gpg --armor --export "$FPR" > RPM-GPG-KEY-vuho
   gpg --armor --export-secret-keys "$FPR" | gh secret set RPM_GPG_PRIVATE_KEY --repo aka-rider/rpm
   gh secret set RPM_GPG_PASSPHRASE --repo aka-rider/rpm      # paste the passphrase when prompted
   gpg --gen-revoke "$FPR" > vuho-rpm-revoke.asc               # keep OUT of the repository
   ```

   Commit `RPM-GPG-KEY-vuho` (replacing the placeholder). The key expires after 5 years: extend it with
   `gpg --quick-set-expire "$FPR" 5y`, re-export the public key and update both secrets.

3. In **aka-rider/vuho**, add the token that lets its release job trigger this repository. Create a
   fine-grained PAT limited to `aka-rider/rpm` with `Contents: Read and write`, then:

   ```sh
   gh secret set RPM_REPO_TOKEN --repo aka-rider/vuho
   ```

   Without it vuho's release job still publishes the RPM and prints the manual command instead.

## Publishing by hand

```sh
gh workflow run release-vuho.yml --repo aka-rider/rpm -f version=1.1.0
```

## Installing

```sh
sudo dnf config-manager addrepo --from-repofile=https://aka-rider.github.io/rpm/vuho.repo
sudo dnf install vuho
```

dnf imports `RPM-GPG-KEY-vuho` on first install and asks you to confirm its fingerprint; it must not
suggest `--nogpgcheck`.
