#!/usr/bin/env bash
# 把 CNB 仓库挂成 origin 的第二个推送地址：`git push` 一次，GitHub 与 CNB 一起更新。
#
# 走的模式是「双 pushurl」而不是镜像仓（mirror）：
#   * origin 的 fetch 地址还是 GitHub（`git pull` / `git fetch` 行为不变）；
#   * origin 挂两个 pushurl，`git push`、`git push origin <分支|标签>` 会依次推到
#     GitHub 和 CNB，任一个失败整个 push 返回非零（不会静默漏推）；
#   * 不需要额外的镜像流水线，也不会有第二个仓库各写各的历史。
#
# 在 aiapp-client 或 aiapp-lib 的仓库根目录跑：`./scripts/setup-cnb-remote.sh`。
# 幂等：已经配好的 pushurl 不会重复添加。
set -euo pipefail

die() {
  echo "$*" >&2
  exit 1
}

repo_root="$(git rev-parse --show-toplevel 2>/dev/null)" || die "当前目录不在 git 仓库里"
cd "$repo_root"

# 仓库名决定 CNB 那边的地址：aiapp-client → wyent/aiapp-client，aiapp-lib → wyent/aiapp-lib。
name="$(basename "$repo_root")"
case "$name" in
  aiapp-client | aiapp-lib) ;;
  *) die "认不出仓库名「$name」：这个脚本只对 aiapp-client / aiapp-lib 生效" ;;
esac

github_url="$(git remote get-url origin 2>/dev/null)" || die "没有 origin 远端"
cnb_url="https://cnb.cool/wyent/${name}.git"

# pushurl 一旦设了，origin 原来的 url 就只用于 fetch，所以 GitHub 那条要显式补进去。
if ! git config --get-all remote.origin.pushurl | grep -qxF "$github_url"; then
  git remote set-url --add --push origin "$github_url"
  echo "已加 pushurl：$github_url"
fi
if ! git config --get-all remote.origin.pushurl | grep -qxF "$cnb_url"; then
  git remote set-url --add --push origin "$cnb_url"
  echo "已加 pushurl：$cnb_url"
fi

echo
echo '现在 git push / git push origin main / git push origin v0.1.0 都会同时推 GitHub 和 CNB。'
echo "CNB 用 HTTPS 推送，第一次会要账号密码（CNB 的访问令牌）；想换成 SSH 就改成 git@cnb.cool:wyent/${name}.git。"
echo
echo "当前的推送地址："
git remote -v | sed 's/^/  /'
