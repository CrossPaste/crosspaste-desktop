# [3.0.0] - 2026-12-22

## ⚡ Arquitetura nativa e desempenho
O CrossPaste Desktop foi reconstruído sobre um núcleo compartilhado em Rust com interfaces nativas SwiftUI + AppKit (macOS), WinUI 3 (Windows x64 e ARM64) e GTK4 (Linux Wayland e X11). Listas virtualizadas, caches limitados e liberação de memória ociosa trazem inicialização mais rápida, menor uso de RAM e suporte nativo a teclado, IME e arrastar e soltar — 100% compatível com o histórico, ajustes e dispositivos 2.x.

## 🔒 Protocolo de sincronização v4 (TLS 1.3 / mTLS) e segurança
Adicionamos autenticação mútua TLS 1.3 em porta única com fixação SPKI e migração automática para dispositivos pareados, mantendo compatibilidade com pares v3 (com fallback HTTP e degradação segura se o TLS falhar). Reutiliza WebSockets para sincronização reversa, adiciona pareamento por nome de host, corrige o PIN de 6 dígitos no Windows e reforça a análise HTML/RTF/UTF-8, verificações de URL/caminho e o encerramento.

## 🔔 Central de notificações, visual e extensões
Cabeçalhos de cartão e barras de título renovados nas três plataformas (ícones macOS recortados), regras unificadas para abrir URLs/arquivos, opção de animação da busca e Central de notificações persistente. Inclui estatísticas de armazenamento, limpeza automática, migração segura, importação/exportação 2.x, proxy HTTP/SOCKS, prioridade OCR, MCP Streamable HTTP, builds ThinLTO e a CLI nativa `crosspaste`.
