#!/bin/sh
# Provision the actual package ownership rules inside the disposable quality
# container. Never prepare the production pathname on the workstation.
set -eu
test -n "${RPTADV_QUALITY_IMAGE:-}"
test "$(id -u)" = 0
test -f /workspace/sysusers/rpt-advanced-phone-gateway.conf
test -f /workspace/tmpfiles/rpt-advanced-phone-gateway.conf
uid=$(stat -c %u /workspace)
gid=$(stat -c %g /workspace)
test "$uid" != 0
if ! getent group "$gid" >/dev/null; then
    groupadd --gid "$gid" rptadv-quality
fi
if ! getent passwd "$uid" >/dev/null; then
    useradd --uid "$uid" --gid "$gid" --no-create-home --home-dir /workspace rptadv-quality
fi
user=$(getent passwd "$uid" | cut -d: -f1)
systemd-sysusers /workspace/sysusers/rpt-advanced-phone-gateway.conf
systemd-tmpfiles --create /workspace/tmpfiles/rpt-advanced-phone-gateway.conf
CARGO_HOME=$(mktemp -d /tmp/rptadv-phone-quality-cargo.XXXXXX)
export CARGO_HOME
chown "$uid:$gid" "$CARGO_HOME"
exec runuser -u "$user" -g "$(getent group "$gid" | cut -d: -f1)" -G rptadv-phone-owners -- "$@"
