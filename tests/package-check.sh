#!/bin/sh
set -eu
name=rpt-advanced-phone-gateway
package=$1
test "$(dpkg-deb -f "$package" Package)" = "$name"
test "$(dpkg-deb -f "$package" Version)" = "$(dpkg-parsechangelog -S Version)"
test "$(dpkg-deb -f "$package" Architecture)" = "$(dpkg --print-architecture)"
deps=$(dpkg-deb -f "$package" Depends)
if printf "%s\n" "$deps" | grep -Eq "(^|, *)rpt-advanced( |,|$)"; then exit 1; fi
for dependency in librptadv-sip-adapter2 librptadv-gateway-pcm1 librptadv-jitter-adapter1 librptadv-iax2-client2 librptadv-codec-g7111 librptadv-codec-gsm1 librptadv-codec-pcm1 librptadv-codec-spandsp1 librptadv-codec-ilbc1; do
    printf '%s\n' "$deps" | grep -Fq "$dependency"
done
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
dpkg-deb -x "$package" "$stage"
dpkg-deb -e "$package" "$stage/DEBIAN"
awk '/Automatically added by dh_installsysusers/{users=NR} /Automatically added by dh_installtmpfiles/{files=NR} END {exit !(users && users < files)}' "$stage/DEBIAN/postinst"
if grep -E "deb-systemd-(invoke|helper) (start|restart|stop|enable)" "$stage/DEBIAN/postinst"; then exit 1; fi
if test -f "$stage/DEBIAN/preinst" && grep -q "deb-systemd-invoke stop" "$stage/DEBIAN/preinst"; then exit 1; fi
sh tests/installed.sh "$stage"
case " ${DEB_BUILD_OPTIONS:-} " in
    *' nocheck '*) ;;
    *) python3 tests/installed-abi.py "$stage/usr/libexec/$name" ;;
esac
