pkgname=syundo
pkgver=0.1.0
pkgrel=1
pkgdesc="Undo pacman transactions: go back to the packages you had before an update, rehearsed on a copy first"
arch=('x86_64')
url="https://github.com/realFelinora/syundo"
license=('MIT')
depends=('pacman' 'bash' 'coreutils' 'curl' 'findutils' 'grep' 'libarchive' 'util-linux')
makedepends=('cargo')
options=('!lto' '!debug')
source=("$pkgname-$pkgver.tar.gz::$url/archive/v$pkgver.tar.gz")
sha256sums=('8b904e628f0c5098eddc5a5620b4e29910a45fb7cd8d298b3445bbe357dc4882')

# Static, so it still runs when the libraries on the disk do not.
export RUSTFLAGS="$RUSTFLAGS -C target-feature=+crt-static"

build() {
  cd "$pkgname-$pkgver"
  cargo build --release --locked
}

check() {
  cd "$pkgname-$pkgver"
  cargo test --locked
}

package() {
  cd "$pkgname-$pkgver"
  install -Dm755 target/release/syundo "$pkgdir/usr/bin/syundo"
  install -Dm644 README.md "$pkgdir/usr/share/doc/$pkgname/README.md"
  install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
}
