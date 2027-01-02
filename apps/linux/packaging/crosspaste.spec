# Package the pre-built native Rust GTK4 GUI and CLI binaries from the Linux portable tarball.
%global debug_package %{nil}
%global _build_id_links none
%global _binary_payload w19.zstdio
%global __provides_exclude_from ^/usr/lib/crosspaste/.*$
# Isolate optional bundled plugin binaries from RPM auto-Requires so CrossPaste core
# stays installable on EL9 (glibc 2.34) even when upstream CrossMouse v0.1.0 is built
# on a newer glibc (2.39) and remains disabled by default. build.sh independently scans
# and reports plugin ELF glibc requirements (and supports CROSSPASTE_BUNDLED_PLUGIN_MAX_GLIBC).
%global __requires_exclude_from ^/usr/lib/crosspaste/plugins/.*$

Name:           crosspaste
Version:        %{app_version}
Release:        %{app_revision}
Summary:        Universal clipboard history and cross-device sync
%if 0%{?with_bundled_crossmouse}
License:        AGPL-3.0-only AND LicenseRef-CrossMouse-Proprietary
%else
License:        AGPL-3.0-only
%endif
URL:            https://crosspaste.com
Source0:        %{archive_name}
%if 0%{?with_repo_config}
Source1:        crosspaste.repo
Source2:        RPM-GPG-KEY-CrossPaste
%endif

Requires:       hicolor-icon-theme
Requires:       curl
Requires:       ca-certificates
Recommends:     tesseract
Suggests:       tesseract-langpack-eng
Suggests:       tesseract-langpack-chi_sim

%description
CrossPaste is a native GTK4 desktop client and CLI for universal clipboard
history and end-to-end encrypted cross-device LAN synchronization, featuring
a bottom-docked search strip, floating quick paste panel, native rich-text
bubble editor, Wayland/X11 integration, and optional OCR.

%prep
%setup -q -c -T
tar -xzf %{SOURCE0} --strip-components=1

%build
# Binaries are compiled ahead of time by Cargo (see apps/linux/scripts/build.sh).

%install
mkdir -p \
    %{buildroot}/usr/lib/crosspaste/bin \
    %{buildroot}/usr/bin \
    %{buildroot}/usr/share/applications \
    %{buildroot}/usr/share/metainfo \
    %{buildroot}/usr/share/icons/hicolor/512x512/apps \
    %{buildroot}/usr/share/icons/hicolor/scalable/actions

install -m 0755 bin/crosspaste-linux %{buildroot}/usr/lib/crosspaste/bin/crosspaste-linux
install -m 0755 bin/crosspaste %{buildroot}/usr/lib/crosspaste/bin/crosspaste
install -m 0755 bin/start.sh %{buildroot}/usr/lib/crosspaste/bin/start.sh
ln -s ../lib/crosspaste/bin/crosspaste-linux %{buildroot}/usr/bin/crosspaste-linux
ln -s ../lib/crosspaste/bin/crosspaste %{buildroot}/usr/bin/crosspaste

install -m 0644 share/applications/com.crosspaste.desktop.desktop \
    %{buildroot}/usr/share/applications/com.crosspaste.desktop.desktop
install -m 0644 share/metainfo/com.crosspaste.desktop.metainfo.xml \
    %{buildroot}/usr/share/metainfo/com.crosspaste.desktop.metainfo.xml
install -m 0644 share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png \
    %{buildroot}/usr/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png
install -m 0644 share/icons/hicolor/scalable/actions/*.svg \
    %{buildroot}/usr/share/icons/hicolor/scalable/actions/

%if 0%{?with_bundled_crossmouse}
mkdir -p %{buildroot}/usr/lib/crosspaste/plugins/com.crosspaste.mouse
install -m 0755 plugins/com.crosspaste.mouse/crossmouse \
    %{buildroot}/usr/lib/crosspaste/plugins/com.crosspaste.mouse/crossmouse
install -m 0644 plugins/com.crosspaste.mouse/manifest.json \
    %{buildroot}/usr/lib/crosspaste/plugins/com.crosspaste.mouse/manifest.json
%endif

%if 0%{?with_repo_config}
# Subscribe installed systems to the signed dnf repository so `dnf upgrade` picks up new releases.
install -D -m 0644 %{SOURCE1} %{buildroot}/etc/yum.repos.d/crosspaste.repo
install -D -m 0644 %{SOURCE2} %{buildroot}/etc/pki/rpm-gpg/RPM-GPG-KEY-CrossPaste
%endif

%check
test -x %{buildroot}/usr/lib/crosspaste/bin/crosspaste-linux
test -x %{buildroot}/usr/lib/crosspaste/bin/crosspaste
test -x %{buildroot}/usr/lib/crosspaste/bin/start.sh
test -L %{buildroot}/usr/bin/crosspaste-linux
test -L %{buildroot}/usr/bin/crosspaste
test -f %{buildroot}/usr/share/applications/com.crosspaste.desktop.desktop
test -f %{buildroot}/usr/share/metainfo/com.crosspaste.desktop.metainfo.xml
test -f %{buildroot}/usr/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png
%if 0%{?with_repo_config}
test -f %{buildroot}/etc/yum.repos.d/crosspaste.repo
test -f %{buildroot}/etc/pki/rpm-gpg/RPM-GPG-KEY-CrossPaste
%endif
%if 0%{?with_bundled_crossmouse}
test -x %{buildroot}/usr/lib/crosspaste/plugins/com.crosspaste.mouse/crossmouse
test -f %{buildroot}/usr/lib/crosspaste/plugins/com.crosspaste.mouse/manifest.json
test -f LICENSE-CrossMouse.txt
%else
test ! -e %{buildroot}/usr/lib/crosspaste/plugins
test ! -e LICENSE-CrossMouse.txt
%endif

# Verify ELF machine architecture matches the RPM target without executing foreign binaries.
case '%{_target_cpu}' in
    x86_64) expected_machine='Advanced Micro Devices X86-64' ;;
    aarch64) expected_machine='AArch64' ;;
    *) expected_machine='' ;;
esac
if [ -n "$expected_machine" ] && command -v readelf >/dev/null 2>&1; then
    for bin in crosspaste-linux crosspaste; do
        LC_ALL=C readelf -h "%{buildroot}/usr/lib/crosspaste/bin/$bin" | grep -F "$expected_machine"
    done
%if 0%{?with_bundled_crossmouse}
    LC_ALL=C readelf -h "%{buildroot}/usr/lib/crosspaste/plugins/com.crosspaste.mouse/crossmouse" | grep -F "$expected_machine"
%endif
fi

%post
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    gtk4-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
elif command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi

%postun
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    gtk4-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
elif command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi

%files
%if 0%{?with_bundled_crossmouse}
%license LICENSE LICENSE-material-symbols.txt LICENSE-gtk4-layer-shell.txt LICENSE-CrossMouse.txt
%else
%license LICENSE LICENSE-material-symbols.txt LICENSE-gtk4-layer-shell.txt
%endif
%if 0%{?with_repo_config}
%config(noreplace) /etc/yum.repos.d/crosspaste.repo
/etc/pki/rpm-gpg/RPM-GPG-KEY-CrossPaste
%endif
/usr/bin/crosspaste-linux
/usr/bin/crosspaste
/usr/lib/crosspaste/
/usr/share/applications/com.crosspaste.desktop.desktop
/usr/share/metainfo/com.crosspaste.desktop.metainfo.xml
/usr/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png
/usr/share/icons/hicolor/scalable/actions/*.svg
