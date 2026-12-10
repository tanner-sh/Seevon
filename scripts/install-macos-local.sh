#!/usr/bin/env bash
# 本机 macOS 构建与安装脚本（默认安装测试版 Beta，传 stable 则安装正式版）
# - 自动确保并信任本机固定代码签名证书 "Seevon Local"，避免每次重装都触发 macOS 钥匙串重复授权
# - 平滑退出运行中的 Seevon、安装到 /Applications/Seevon.app
# - 注销并清理 target 下的临时 .app，避免 Spotlight / LaunchServices 出现两个 Seevon
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO_ROOT"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "此脚本仅用于 macOS 本机打包安装。" >&2
  exit 1
fi

EDITION="${1:-${SEEVON_EDITION:-beta}}"
CERT_NAME="${SEEVON_LOCAL_CERT:-Seevon Local}"
KEYCHAIN="$HOME/Library/Keychains/login.keychain-db"

ensure_local_codesign_cert() {
  if security find-identity -v -p codesigning "$KEYCHAIN" 2>/dev/null | grep -Fq "\"$CERT_NAME\""; then
    return 0
  fi

  echo "[install-macos-local] 正在创建并信任本机固定代码签名证书 \"$CERT_NAME\"..."
  local tmp_dir
  tmp_dir="$(mktemp -d)"
  trap 'rm -rf "$tmp_dir"' RETURN

  cat > "$tmp_dir/cert.conf" <<EOF
[ req ]
default_bits       = 2048
distinguished_name = req_distinguished_name
x509_extensions    = codesign_ext
prompt             = no

[ req_distinguished_name ]
CN = $CERT_NAME

[ codesign_ext ]
basicConstraints       = critical,CA:FALSE
keyUsage               = critical,digitalSignature
extendedKeyUsage       = critical,codeSigning
subjectKeyIdentifier   = hash
EOF

  openssl req -x509 -newkey rsa:2048 -nodes \
    -keyout "$tmp_dir/key.pem" \
    -out "$tmp_dir/cert.pem" \
    -days 3650 \
    -config "$tmp_dir/cert.conf" 2>/dev/null

  openssl pkcs12 -export \
    -inkey "$tmp_dir/key.pem" \
    -in "$tmp_dir/cert.pem" \
    -out "$tmp_dir/cert.p12" \
    -passout pass:seevon-local \
    -legacy 2>/dev/null || \
  openssl pkcs12 -export \
    -inkey "$tmp_dir/key.pem" \
    -in "$tmp_dir/cert.pem" \
    -out "$tmp_dir/cert.p12" \
    -passout pass:seevon-local 2>/dev/null

  security import "$tmp_dir/cert.p12" -k "$KEYCHAIN" -P seevon-local -T /usr/bin/codesign >/dev/null
  security add-trusted-cert -r trustRoot -p codeSign -k "$KEYCHAIN" "$tmp_dir/cert.pem" >/dev/null || true
}

ensure_local_codesign_cert

SIGN_IDENTITY="${APPLE_SIGNING_IDENTITY:-$CERT_NAME}"
echo "[install-macos-local] 使用签名身份: $SIGN_IDENTITY (版本模式: $EDITION)"

EXTRA_CARGO_ARGS=()
if [[ "$EDITION" == "stable" ]]; then
  EXTRA_CARGO_ARGS+=(--no-default-features)
fi

if [[ ${#EXTRA_CARGO_ARGS[@]} -gt 0 ]]; then
  SEEVON_EDITION="$EDITION" APPLE_SIGNING_IDENTITY="$SIGN_IDENTITY" \
    npx -w @seevon/desktop tauri build --bundles app -- "${EXTRA_CARGO_ARGS[@]}"
else
  SEEVON_EDITION="$EDITION" APPLE_SIGNING_IDENTITY="$SIGN_IDENTITY" \
    npx -w @seevon/desktop tauri build --bundles app
fi

BUILT_APP="$REPO_ROOT/target/release/bundle/macos/Seevon.app"
if [[ ! -d "$BUILT_APP" ]]; then
  echo "未找到构建产物: $BUILT_APP" >&2
  exit 1
fi

# 保险起见：对内置 sidecar 与主 .app 按固定证书与固定标识符重新签名（不启用联网时间戳）
for bin in "$BUILT_APP/Contents/MacOS/"*; do
  fname="$(basename "$bin")"
  if [[ "$fname" != "seevon-desktop" && -f "$bin" ]]; then
    codesign --force --sign "$SIGN_IDENTITY" --timestamp=none --identifier "com.seevon.cli" "$bin"
  fi
done
codesign --force --sign "$SIGN_IDENTITY" --timestamp=none --identifier "com.seevon.desktop" "$BUILT_APP"

# 检测当前签名是否具备付费 Apple Developer TeamIdentifier：
# macOS securityd 对无 TeamIdentifier 的本地自签证书仍按二进制 cdhash 校验钥匙串 Partition ID，每次重编译都会重复弹框。
# 因此本地自签构建自动启用 Seevon 原生 0600 私有凭据文件（credentials.json），优先复用当前已运行/已授权旧版无损导出，后续永久零弹窗。
HAS_TEAM_ID=0
CODESIGN_INFO="$(codesign -dvv "$BUILT_APP" 2>&1 || true)"
if [[ "$CODESIGN_INFO" != *"TeamIdentifier=not set"* ]]; then
  HAS_TEAM_ID=1
fi
LOCAL_CRED_DIR="$HOME/Library/Application Support/com.seevon.desktop"
LOCAL_CRED_FILE="$LOCAL_CRED_DIR/credentials.json"

if [[ "$HAS_TEAM_ID" -eq 0 && ! -f "$LOCAL_CRED_FILE" && -x "/Applications/Seevon.app/Contents/MacOS/seevon" ]]; then
  /Applications/Seevon.app/Contents/MacOS/seevon auth use-local-store >/dev/null 2>&1 || true
fi

echo "[install-macos-local] 正在退出运行中的 Seevon..."
osascript -e 'tell application "Seevon" to quit' 2>/dev/null || true
for _ in 1 2 3 4 5 6; do
  pgrep -f "/Applications/Seevon.app/Contents/MacOS/seevon-desktop" >/dev/null || break
  sleep 1
done
pkill -f "/Applications/Seevon.app/Contents/MacOS/seevon" 2>/dev/null || true

echo "[install-macos-local] 正在安装到 /Applications/Seevon.app..."
rm -rf /Applications/Seevon.app
ditto "$BUILT_APP" /Applications/Seevon.app
xattr -dr com.apple.quarantine /Applications/Seevon.app 2>/dev/null || true

if [[ "$HAS_TEAM_ID" -eq 0 && ! -f "$LOCAL_CRED_FILE" ]]; then
  if security find-generic-password -s "com.seevon.desktop" "$KEYCHAIN" >/dev/null 2>&1; then
    echo "[install-macos-local] 检测到历史钥匙串凭据，正在执行一次性迁移至本机 0600 私有存储（以后重装将不再弹出密码框）..."
    /Applications/Seevon.app/Contents/MacOS/seevon --standalone auth use-local-store || true
  else
    mkdir -p "$LOCAL_CRED_DIR"
    (umask 077 && printf '{}' > "$LOCAL_CRED_FILE")
    echo "[install-macos-local] 已初始化本机 0600 私有凭据存储: $LOCAL_CRED_FILE"
  fi
fi

LSR="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
if [[ -x "$LSR" ]]; then
  "$LSR" -u "$BUILT_APP" 2>/dev/null || true
  REAL_BUILT="$(cd "$(dirname "$BUILT_APP")" && pwd -P)/$(basename "$BUILT_APP")"
  "$LSR" -u "$REAL_BUILT" 2>/dev/null || true
fi
rm -rf "$REPO_ROOT/target/release/bundle"

echo "[install-macos-local] 签名校验:"
codesign --verify --deep --strict /Applications/Seevon.app
codesign -d -r- /Applications/Seevon.app 2>&1

open /Applications/Seevon.app
echo "[install-macos-local] 已安装并启动 /Applications/Seevon.app"
