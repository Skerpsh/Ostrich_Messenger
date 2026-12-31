#!/bin/sh
# The Electron app's files that its package manager left behind (an RPM
# upgrade keeps what the old package did not list): this package has none
# of its own there.
rm -rf /opt/Ostrich/resources /opt/Ostrich/locales

# /usr/bin/ostrich-desktop points to the program, as the Electron packages
# had it (through update-alternatives where there is one).
if command -v update-alternatives >/dev/null 2>&1; then
    if [ -L /usr/bin/ostrich-desktop ] && [ "$(readlink /usr/bin/ostrich-desktop)" != /etc/alternatives/ostrich-desktop ]; then
        rm -f /usr/bin/ostrich-desktop
    fi
    update-alternatives --install /usr/bin/ostrich-desktop ostrich-desktop /opt/Ostrich/ostrich-desktop 100 ||
        ln -sf /opt/Ostrich/ostrich-desktop /usr/bin/ostrich-desktop
else
    ln -sf /opt/Ostrich/ostrich-desktop /usr/bin/ostrich-desktop
fi

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t /usr/share/icons/hicolor || true
fi
exit 0
