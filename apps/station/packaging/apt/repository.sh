#!/bin/bash
# Build the signed APT repository from a folder of .deb files:
#   apps/station/packaging/apt/repository.sh DEBS_DIR OUT_DIR
# It is made anew for every release, from the packages of the releases that stay in it, so it has no state to lose.
# A prerelease (0.1.0~rc.1) goes into the channel beta only, a release into stable and beta.
# APT_SIGNING_KEY holds the private GPG key in armor. Runs in Docker, nothing is installed.
set -euo pipefail
: "${APT_SIGNING_KEY:?the armored private key}"
debs=$(cd "$1" && pwd); mkdir -p "$2"; out=$(cd "$2" && pwd)
[ -z "$(ls -A "$out")" ] || { echo "$out is not empty" >&2; exit 1; }
# the key goes in through stdin: not an argument, an environment variable of the container or a file
printf '%s\n' "$APT_SIGNING_KEY" | docker run --rm -i -v "$debs:/debs:ro" -v "$out:/out" -e OWNER="$(id -u):$(id -g)" \
    ubuntu:24.04 bash -c '
set -euo pipefail
export GNUPGHOME=$(mktemp -d) DEBIAN_FRONTEND=noninteractive
cat >/dev/shm/key
{ apt-get update -qq && apt-get install -y -qq --no-install-recommends apt-utils gnupg; } >/tmp/log 2>&1 || { cat /tmp/log >&2; exit 1; }
gpg --batch --quiet --import /dev/shm/key; rm /dev/shm/key
key=$(gpg --batch --list-secret-keys --with-colons | sed -n "/^fpr/{s/^fpr:*//; s/:.*//; p; q}")
[ -n "$key" ] || { echo "no private key in APT_SIGNING_KEY" >&2; exit 1; }
cd /out
gpg --batch --export "$key" >verso.gpg

for deb in /debs/*.deb; do
    name=$(dpkg-deb -f "$deb" Package) version=$(dpkg-deb -f "$deb" Version) arch=$(dpkg-deb -f "$deb" Architecture)
    case $name in verso-station | verso-desktop) ;; *) false ;; esac || { echo "$deb: the package is called $name" >&2; exit 1; }
    case $version in *~dev*) echo "$deb: a local build is not for the repository" >&2; exit 1 ;; *~*) channel=beta ;; *) channel=stable ;; esac
    # 0.1.0-rc.1 in the file name, as in the release: a plain name survives any web server
    install -Dm644 "$deb" "pool/$channel/${name}_${version//\~/-}_$arch.deb"
done
mkdir -p pool/stable pool/beta

for suite in stable beta; do
    pools=pool/stable; [ $suite = stable ] || pools="pool/stable pool/beta"
    for arch in amd64 arm64; do
        dir=dists/$suite/main/binary-$arch; mkdir -p "$dir"
        for pool in $pools; do apt-ftparchive --arch $arch packages $pool; done >"$dir/Packages"
        gzip -9nk "$dir/Packages"
    done
    apt-ftparchive -o APT::FTPArchive::Release::Origin=Verso -o APT::FTPArchive::Release::Label=Verso \
        -o APT::FTPArchive::Release::Suite=$suite -o APT::FTPArchive::Release::Codename=$suite \
        -o APT::FTPArchive::Release::Architectures="amd64 arm64" -o APT::FTPArchive::Release::Components=main \
        -o APT::FTPArchive::Release::Acquire-By-Hash=yes release dists/$suite >/tmp/Release
    mv /tmp/Release dists/$suite/Release
    # by hash: a cache between here and the user may still have the old index under the plain name
    for index in dists/$suite/main/binary-*/Packages*; do
        hash=$(dirname "$index")/by-hash/SHA256; mkdir -p "$hash"
        cp "$index" "$hash/$(sha256sum "$index" | cut -d" " -f1)"
    done
    gpg --batch --yes --local-user "$key" --digest-algo SHA512 --clearsign -o dists/$suite/InRelease dists/$suite/Release
    gpg --batch --yes --local-user "$key" --digest-algo SHA512 --armor --detach-sign -o dists/$suite/Release.gpg dists/$suite/Release
    echo "$suite: $(sed -n "s/^Package: //p; s/^Version: //p" dists/$suite/main/binary-*/Packages | paste -d" " - - | sort -uV | paste -sd"," -)"
done
rmdir pool/* 2>/dev/null || true
chown -R "$OWNER" /out
echo "signed with $key"
'
