# [3.0.1] - 2026-12-29

## 📋 Formatos editáveis Office/WPS/iWork, filtros e polimento de UI
Preserva formatos nativos do Microsoft Office, WPS Office e Apple iWork no histórico e na sincronização para colar formas, slides e planilhas editáveis. Adiciona controles de gravação local por tipo com dicas, botão Limpar no editor de atalhos, nome do dispositivo nos cartões de pareamento, início frio silencioso sem abrir a Busca e guia de permissão de Colagem automática no macOS 27 / 27.3.

## 🔒 Segurança, recuperação Protocolo v4 e sincronização
Recupera automaticamente pares do Protocolo v4 após rotação de certificado TLS ou reinstalação sem downgrade, exigindo credenciais reais e criptografia em todas as rotas LAN. Limita leituras da área de transferência, protege ImageIO/WIC contra bombas de pixels, reforça backups contra symlinks e bombas ZIP, permite que a sincronização manual ignore filtros automáticos e adiciona QR URI `crosspaste://pair` e pareamento CLI `host[:port]`.

## ⚡ Config atômica, correções multiplataforma e MCP ampliado
Migra configurações para `config.json` v2 e `state.json` v1 atômicos e divide o SQLite em escritor único com pool de leitura concorrente. Migra o início da Microsoft Store para MSIX `StartupTask`, corrige imagens de renderização tardia no Windows e corridas de eco no Wayland, amplia o servidor MCP para 11 ferramentas, ativa NativeAOT com desinstalador assinado no Windows e adiciona suporte a 10 idiomas na Microsoft Store.

# [3.0.0] - 2026-12-22

## ⚡ Arquitetura nativa e desempenho
O CrossPaste Desktop foi reconstruído sobre um núcleo compartilhado em Rust com interfaces nativas SwiftUI + AppKit (macOS), WinUI 3 (Windows x64 e ARM64) e GTK4 (Linux Wayland e X11). Listas virtualizadas, caches limitados e liberação de memória ociosa trazem inicialização mais rápida, menor uso de RAM e suporte nativo a teclado, IME e arrastar e soltar — 100% compatível com o histórico, ajustes e dispositivos 2.x.

## 🔒 Protocolo de sincronização v4 (TLS 1.3 / mTLS) e segurança
Adicionamos autenticação mútua TLS 1.3 em porta única com fixação SPKI e migração automática para dispositivos pareados, mantendo compatibilidade com pares v3 (com fallback HTTP e degradação segura se o TLS falhar). Reutiliza WebSockets para sincronização reversa, adiciona pareamento por nome de host, corrige o PIN de 6 dígitos no Windows e reforça a análise HTML/RTF/UTF-8, verificações de URL/caminho e o encerramento.

## 🔔 Central de notificações, visual e extensões
Cabeçalhos de cartão e barras de título renovados nas três plataformas (ícones macOS recortados), regras unificadas para abrir URLs/arquivos, opção de animação da busca e Central de notificações persistente. Inclui estatísticas de armazenamento, limpeza automática, migração segura, importação/exportação 2.x, proxy HTTP/SOCKS, prioridade OCR, MCP Streamable HTTP, builds ThinLTO e a CLI nativa `crosspaste`.
