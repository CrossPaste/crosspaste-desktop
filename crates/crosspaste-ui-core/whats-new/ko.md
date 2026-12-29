# [3.0.1] - 2026-12-29

## 📋 Office/WPS/iWork 편집 형식 유지, 기록 필터 및 UI 개선
Microsoft Office, WPS Office, Apple iWork의 네이티브 형식을 기록과 동기화에서 유지해 도형·슬라이드·표를 편집 가능한 상태로 붙여넣을 수 있습니다. 유형별 로컬 기록 토글과 툴팁, 단축키 편집기의 지우기 버튼, 페어링 카드의 요청 기기명 표시, 콜드 스타트 시 검색창 숨김, macOS 27 / 27.3 자동 붙여넣기 권한 안내를 추가했습니다.

## 🔒 보안 강화, 프로토콜 v4 복구 및 동기화 개선
TLS 인증서 교체나 재설치 후 프로토콜 v4 기기를 다운그레이드 없이 자동 복구하며 모든 LAN 경로에서 실제 페어링 자격 증명과 암호화 동기화를 강제합니다. 클립보드 읽기 상한과 ImageIO/WIC 픽셀 폭탄 방어, 백업의 심볼릭 링크·ZIP 폭탄 차단을 강화했고, 수동 동기화의 자동 필터 우회, 페어링 v3 QR URI(`crosspaste://pair`) 및 CLI `host[:port]` 페어링을 지원합니다.

## ⚡ 원자적 설정, 플랫폼 수정 및 MCP 확장
설정을 충돌 안전한 `config.json` v2와 `state.json` v1로 이전하고 SQLite를 단일 쓰기와 동시 읽기 풀로 분리했습니다. Microsoft Store 자동 실행을 네이티브 MSIX `StartupTask`로 전환하고 Windows 지연 렌더링 이미지와 Linux Wayland 에코 경합을 수정했습니다. MCP 서버를 11개 도구로 확장하고 Windows NativeAOT 기본화, 서명된 제거 프로그램, 10개 언어 스토어 지원을 추가했습니다.

# [3.0.0] - 2026-12-22

## ⚡ 네이티브 데스크톱 아키텍처 및 성능
공유 Rust 코어와 macOS(SwiftUI + AppKit), Windows(WinUI 3, x64 & ARM64), Linux(GTK4, Wayland & X11) 네이티브 UI로 CrossPaste Desktop을 전면 재구축했습니다. 가상화 카드 목록, 제한된 미디어 캐시, 유휴 메모리 회수로 빠른 실행과 낮은 메모리 사용량, 네이티브 키보드·IME·드래그 앤 드롭을 제공하며 기존 2.x 기록·설정·페어링 기기와 100% 호환됩니다.

## 🔒 동기화 프로토콜 v4(TLS 1.3 / mTLS) 및 보안
SPKI 피닝과 자동 전환을 지원하는 단일 포트 TLS 1.3 상호 인증을 추가하고 v3 기기와의 호환성을 유지했습니다(TLS-First 지연 시 HTTP 폴백 및 TLS 초기화 실패 시 안전 저하 지원). 역방향 동기화 WebSocket 재사용, 호스트명 페어링, Windows 6자리 PIN 입력 수정을 포함하고 HTML/RTF/UTF-8 파싱, URL/경로 검증, 종료 처리를 강화했습니다.

## 🔔 알림 센터, UI 개선 및 확장 기능
세 플랫폼의 카드 헤더와 상세 제목 표시줄을 새롭게 다듬고(macOS 여백 제거 아이콘 적용), URL/파일 열기 규칙을 통일했으며 검색 애니메이션 토글과 지속형 알림 센터를 추가했습니다. 실시간 저장소 통계, 자동 정리, 안전한 저장소 이전, 2.x 가져오기/내보내기, HTTP/SOCKS 프록시, OCR 언어 우선순위, Streamable HTTP MCP, ThinLTO 빌드, 네이티브 `crosspaste` CLI를 제공합니다.
