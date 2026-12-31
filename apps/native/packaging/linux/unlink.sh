#!/bin/sh
# Only when the package is removed, not when a newer one replaces it
# (dpkg: "upgrade"; rpm: 1; pacman runs post_remove only on removal).
case "$1" in
    upgrade | failed-upgrade | abort-install | abort-upgrade | 1) exit 0 ;;
esac
if command -v update-alternatives >/dev/null 2>&1; then
    update-alternatives --remove ostrich-desktop /opt/Ostrich/ostrich-desktop || true
else
    rm -f /usr/bin/ostrich-desktop
fi
exit 0
