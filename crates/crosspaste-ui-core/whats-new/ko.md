# [3.0.0] - 2026-12-22

## ⚡ 네이티브 데스크톱 아키텍처 및 성능
공유 Rust 코어와 macOS(SwiftUI + AppKit), Windows(WinUI 3, x64 & ARM64), Linux(GTK4, Wayland & X11) 네이티브 UI로 CrossPaste Desktop을 전면 재구축했습니다. 가상화 카드 목록, 제한된 미디어 캐시, 유휴 메모리 회수로 빠른 실행과 낮은 메모리 사용량, 네이티브 키보드·IME·드래그 앤 드롭을 제공하며 기존 2.x 기록·설정·페어링 기기와 100% 호환됩니다.

## 🔒 동기화 프로토콜 v4(TLS 1.3 / mTLS) 및 보안
SPKI 피닝과 자동 전환을 지원하는 단일 포트 TLS 1.3 상호 인증을 추가하고 v3 기기와의 호환성을 유지했습니다(TLS-First 지연 시 HTTP 폴백 및 TLS 초기화 실패 시 안전 저하 지원). 역방향 동기화 WebSocket 재사용, 호스트명 페어링, Windows 6자리 PIN 입력 수정을 포함하고 HTML/RTF/UTF-8 파싱, URL/경로 검증, 종료 처리를 강화했습니다.

## 🔔 알림 센터, UI 개선 및 확장 기능
세 플랫폼의 카드 헤더와 상세 제목 표시줄을 새롭게 다듬고(macOS 여백 제거 아이콘 적용), URL/파일 열기 규칙을 통일했으며 검색 애니메이션 토글과 지속형 알림 센터를 추가했습니다. 실시간 저장소 통계, 자동 정리, 안전한 저장소 이전, 2.x 가져오기/내보내기, HTTP/SOCKS 프록시, OCR 언어 우선순위, Streamable HTTP MCP, ThinLTO 빌드, 네이티브 `crosspaste` CLI를 제공합니다.
