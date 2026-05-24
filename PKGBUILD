# Maintainer: Remirth <n.jakob.bergstrom@outlook.com>
pkgname=waman
pkgver=0.1.0
pkgrel=1
pkgdesc="Install and launch web apps (PWAs) on Linux"
arch=('x86_64')
url="https://github.com/remirth/waman"
license=('MIT')
depends=()
makedepends=('rust' 'cargo' 'scdoc')
source=("$pkgname-$pkgver.tar.gz::$url/archive/refs/tags/v$pkgver.tar.gz")
sha256sums=('SKIP')
# ^^^ Replace 'SKIP' with the actual SHA-256 checksum before AUR submission.
# Generate with: sha256sum "$pkgname-$pkgver.tar.gz"

build() {
    cd "waman-$pkgver"
    
    # Build the release binary
    cargo build --release --locked
    
    # Generate man page from scdoc
    scdoc < doc/waman.1.scd > waman.1
    
    # Generate shell completions
    ./scripts/generate-completions.sh completions
}

package() {
    cd "waman-$pkgver"
    
    # Install binary
    install -Dm755 "target/release/waman" "$pkgdir/usr/bin/waman"
    
    # Install shell completions
    install -Dm644 "completions/waman.bash" "$pkgdir/usr/share/bash-completion/completions/waman"
    install -Dm644 "completions/_waman" "$pkgdir/usr/share/zsh/site-functions/_waman"
    install -Dm644 "completions/waman.fish" "$pkgdir/usr/share/fish/vendor_completions.d/waman.fish"
    
    # Install man page
    install -Dm644 "waman.1" "$pkgdir/usr/share/man/man1/waman.1"
    
    # Install license
    install -Dm644 "LICENSE" "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
}
