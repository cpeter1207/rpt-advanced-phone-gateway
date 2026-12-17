#!/bin/sh
# A package may supply the worker and its inactive units only.
set -eu
root=$1
name=rpt-advanced-phone-gateway
multiarch=$(dpkg-architecture -qDEB_HOST_MULTIARCH)
unit=$root/usr/lib/systemd/system/$name
test -x "$root/usr/libexec/$name"
test -f "$unit.socket"
test -f "$unit@.service"
grep -Fx "ExecStart=/usr/libexec/$name rpt-advanced /usr/lib/$multiarch/rpt_advanced /usr/lib/$multiarch/librptadv_sip_adapter.so.2" "$unit@.service"
grep -Fx 'StandardInput=socket' "$unit@.service"
grep -Fx 'Type=notify' "$unit@.service"
grep -Fx 'NotifyAccess=main' "$unit@.service"
grep -Fx 'WatchdogSec=20s' "$unit@.service"
grep -Fx 'TimeoutStartSec=75s' "$unit@.service"
grep -Fx 'TimeoutAbortSec=2s' "$unit@.service"
grep -Fx 'TimeoutStopSec=3s' "$unit@.service"
grep -Fx 'DynamicUser=yes' "$unit@.service"
grep -Fx "SupplementaryGroups=rptadv-phone-owners" "$unit@.service"
grep -Fx "ReadWritePaths=/run/rpt-advanced-phone/owners.lock" "$unit@.service"
grep -Fx "g rptadv-phone-owners -" "$root/usr/lib/sysusers.d/$name.conf"
grep -Fx "d /run/rpt-advanced-phone 0755 root root -" "$root/usr/lib/tmpfiles.d/$name.conf"
grep -Fx "f /run/rpt-advanced-phone/owners.lock 0660 root rptadv-phone-owners -" "$root/usr/lib/tmpfiles.d/$name.conf"
grep -Fx 'Accept=yes' "$unit.socket"
grep -Fx 'SocketUser=rpt-advanced' "$unit.socket"
grep -Fx 'SocketMode=0600' "$unit.socket"
grep -Fx "MaxConnections=8192" "$unit.socket"
grep -Fx "Backlog=8192" "$unit.socket"
grep -Fx "TriggerLimitBurst=16384" "$unit.socket"
grep -Fx 'RemoveOnStop=yes' "$unit.socket"
if grep -Eq '^\[Install\]|^(Wants|Requires|PartOf|Conflicts|BindsTo)=' "$unit"*; then exit 1; fi
test ! -e "$root/etc"
test -z "$(find "$root" -name '*.so' -o -name '*.so.[0-9]*' -o -name rpt-advanced.service)"
if "$root/usr/libexec/$name" </dev/null; then exit 1; fi
