# Gói .rpm từ binary đã build sẵn (./build-portable.sh). Không build lại ở đây.
#   rpmbuild -bb --define "_version X" --define "stage /đường/dẫn/thư/mục/gốc" switch-sound.spec
%global debug_package %{nil}
%global _build_id_links none
%global __os_install_post %{nil}

Name:           switch-sound
Version:        %{_version}
Release:        1
Summary:        Chọn thiết bị phát âm thanh cho từng ứng dụng, phụ đề trực tiếp chạy trên máy
License:        MIT and OFL-1.1
URL:            https://github.com/tandat2909/Switch-Sound-Live-Caption
ExclusiveArch:  x86_64

# Thư viện app nạp lúc chạy bằng dlopen (winit, femtovg): rpm không tự thấy, ghi theo soname
# để dùng chung cho Fedora, RHEL/Alma/Rocky, openSUSE.
Requires:       libX11.so.6()(64bit)
Requires:       libX11-xcb.so.1()(64bit)
Requires:       libXcursor.so.1()(64bit)
Requires:       libXi.so.6()(64bit)
Requires:       libxkbcommon.so.0()(64bit)
Requires:       libxkbcommon-x11.so.0()(64bit)
Requires:       libwayland-client.so.0()(64bit)
Requires:       libwayland-egl.so.1()(64bit)
Requires:       libEGL.so.1()(64bit)
Requires:       libGL.so.1()(64bit)
Recommends:     (pipewire-pulseaudio or pulseaudio)
Recommends:     mesa-vulkan-drivers
Recommends:     zenity

%description
Chọn thiết bị phát âm thanh cho từng ứng dụng trên Linux (PipeWire/PulseAudio):
Bluetooth, loa máy, tai nghe dây, USB, HDMI. Mỗi luồng âm thanh chọn thiết bị riêng,
có thể phát ra nhiều thiết bị cùng lúc, ghim quy tắc cho từng ứng dụng,
tự chuyển khi Bluetooth ngắt/kết nối lại. Phụ đề trực tiếp cho từng nguồn
(nhận dạng giọng nói và dịch chạy hoàn toàn trên máy, model tải về khi dùng lần đầu),
sao chép và lưu phụ đề kèm thời gian (.txt, .srt). Có icon khay hệ thống và công cụ dòng lệnh.

%install
cp -a %{stage}/. %{buildroot}/

%files
%{_bindir}/switch-sound
%{_bindir}/switch-sound-gui
%{_bindir}/switch-sound-translate
%{_bindir}/switch-sound-whisper
%{_datadir}/applications/switch-sound.desktop
%config(noreplace) %{_sysconfdir}/xdg/autostart/switch-sound.desktop
%{_datadir}/icons/hicolor/256x256/apps/switch-sound.png
%{_datadir}/icons/hicolor/128x128/apps/switch-sound.png
%license %{_datadir}/licenses/switch-sound/LICENSE
%license %{_datadir}/licenses/switch-sound/OFL-BeVietnamPro.txt
