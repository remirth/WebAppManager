# Maintainer: Remirth <n.jakob.bergstrom@outlook.com>
pkgname=wao
pkgver=0.1.0
pkgrel=1
pkgdesc="Install and launch web apps (PWAs) on Linux"
arch=('x86_64')
url="https://github.com/remirth/WebAppOpener"
license=('MIT')
depends=()
makedepends=('rust' 'cargo' 'scdoc')
source=("$pkgname-$pkgver.tar.gz::$url/archive/refs/tags/v$pkgver.tar.gz")
sha256sums=('SKIP')  # Replace with actual checksum after first build

build() {
    cd "WebAppOpener-$pkgver"
    
    # Build the release binary
    cargo build --release --locked
    
    # Generate man page from scdoc
    scdoc < doc/wao.1.scd > wao.1
    
    # Generate shell completions
    ./scripts/generate-completions.sh completions
}

package() {
    cd "WebAppOpener-$pkgver"
    
    # Install binary
    install -Dm755 "target/release/web_app_opener" "$pkgdir/usr/bin/wao"
    
    # Install shell completions
    install -Dm644 "completions/wao.bash" "$pkgdir/usr/share/bash-completion/completions/wao"
    install -Dm644 "completions/_wao" "$pkgdir/usr/share/zsh/site-functions/_wao"
    install -Dm644 "completions/wao.fish" "$pkgdir/usr/share/fish/vendor_completions.d/wao.fish"
    
    # Install man page
    install -Dm644 "wao.1" "$pkgdir/usr/share/man/man1/wao.1"
    
    # Install license
    install -Dm644 "LICENSE" "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
}
