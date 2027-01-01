/**
 * Chrome extension-specific translations that don't exist in the desktop Fluent catalogs.
 * These are merged with `translations.generated.ts` at runtime.
 */
export const extensionMessages: Record<string, Record<string, string>> = {
  en: {
    clipboard: "Clipboard",
    file_drag_not_supported: "File drag is not supported",
    file_content_not_saved: "Files over 1 MB are saved as metadata only",
    no_matching_items: "No matching items",
    desktop_app_active: "Desktop app is running — extension paused",
    time: "Time",
    get_native_app: "Get the native app",
    empty_clipboard_desc: "Copy text, links, images, or files to save them here",
    cloud_devices_placeholder_desc:
      "Sign in to your CrossPaste Cloud account to view and sync devices from this browser.",
  },
  de: {
    clipboard: "Zwischenablage",
    file_drag_not_supported: "Datei-Ziehen wird nicht unterstützt",
    file_content_not_saved: "Dateien über 1 MB werden nur als Metadaten gespeichert",
    no_matching_items: "Keine passenden Einträge",
    desktop_app_active: "Desktop-App läuft — Erweiterung pausiert",
    time: "Zeit",
    get_native_app: "Native App laden",
    empty_clipboard_desc:
      "Kopieren Sie Text, Links, Bilder oder Dateien, um sie hier zu speichern",
    cloud_devices_placeholder_desc:
      "Melden Sie sich bei Ihrem CrossPaste Cloud-Konto an, um Geräte in diesem Browser anzuzeigen und zu synchronisieren.",
  },
  es: {
    clipboard: "Portapapeles",
    file_drag_not_supported: "No se admite arrastrar archivos",
    file_content_not_saved: "Los archivos mayores de 1 MB solo se guardan como metadatos",
    no_matching_items: "No hay elementos coincidentes",
    desktop_app_active: "La app de escritorio está activa — extensión en pausa",
    time: "Hora",
    get_native_app: "Obtener app nativa",
    empty_clipboard_desc:
      "Copia texto, enlaces, imágenes o archivos para guardarlos aquí",
    cloud_devices_placeholder_desc:
      "Inicia sesión en tu cuenta de CrossPaste Cloud para ver y sincronizar dispositivos desde este navegador.",
  },
  fa: {
    clipboard: "کلیپ‌بورد",
    file_drag_not_supported: "کشیدن فایل پشتیبانی نمی‌شود",
    file_content_not_saved: "فایل‌های بزرگ‌تر از ۱ مگابایت فقط به‌صورت فراداده ذخیره می‌شوند",
    no_matching_items: "موردی یافت نشد",
    desktop_app_active: "برنامه دسکتاپ در حال اجرا است — افزونه متوقف شده",
    time: "زمان",
    get_native_app: "دریافت برنامه بومی",
    empty_clipboard_desc:
      "متن، پیوند، تصویر یا فایل را کپی کنید تا در اینجا ذخیره شود",
    cloud_devices_placeholder_desc:
      "برای مشاهده و همگام‌سازی دستگاه‌ها از این مرورگر، وارد حساب CrossPaste Cloud خود شوید.",
  },
  fr: {
    clipboard: "Presse-papiers",
    file_drag_not_supported: "Le glisser-déposer de fichiers n'est pas pris en charge",
    file_content_not_saved: "Les fichiers de plus de 1 Mo sont enregistrés en métadonnées uniquement",
    no_matching_items: "Aucun élément correspondant",
    desktop_app_active: "L'application de bureau fonctionne — extension en pause",
    time: "Heure",
    get_native_app: "Obtenir l'app native",
    empty_clipboard_desc:
      "Copiez du texte, des liens, des images ou des fichiers pour les enregistrer ici",
    cloud_devices_placeholder_desc:
      "Connectez-vous à votre compte CrossPaste Cloud pour afficher et synchroniser vos appareils depuis ce navigateur.",
  },
  ja: {
    clipboard: "クリップボード",
    file_drag_not_supported: "ファイルのドラッグはサポートされていません",
    file_content_not_saved: "1 MB を超えるファイルはメタデータのみ保存されます",
    no_matching_items: "一致する項目がありません",
    desktop_app_active: "デスクトップアプリが実行中 — 拡張機能は一時停止中",
    time: "時刻",
    get_native_app: "ネイティブアプリを入手",
    empty_clipboard_desc:
      "テキスト、リンク、画像、またはファイルをコピーするとここに保存されます",
    cloud_devices_placeholder_desc:
      "CrossPaste Cloud アカウントにサインインすると、このブラウザーからデバイスを表示・同期できます。",
  },
  ko: {
    clipboard: "클립보드",
    file_drag_not_supported: "파일 드래그는 지원되지 않습니다",
    file_content_not_saved: "1 MB를 초과하는 파일은 메타데이터만 저장됩니다",
    no_matching_items: "일치하는 항목 없음",
    desktop_app_active: "데스크톱 앱 실행 중 — 확장 프로그램 일시 중지",
    time: "시간",
    get_native_app: "네이티브 앱 받기",
    empty_clipboard_desc:
      "텍스트, 링크, 이미지 또는 파일을 복사하면 여기에 저장됩니다",
    cloud_devices_placeholder_desc:
      "CrossPaste Cloud 계정에 로그인하여 이 브라우저에서 기기를 확인하고 동기화하세요.",
  },
  pt: {
    clipboard: "Área de transferência",
    file_drag_not_supported: "Arrastar arquivos não é suportado",
    file_content_not_saved: "Arquivos acima de 1 MB são salvos apenas como metadados",
    no_matching_items: "Nenhum item correspondente",
    desktop_app_active: "App de desktop em execução — extensão pausada",
    time: "Hora",
    get_native_app: "Baixar app nativo",
    empty_clipboard_desc:
      "Copie texto, links, imagens ou arquivos para salvá-los aqui",
    cloud_devices_placeholder_desc:
      "Entre na sua conta CrossPaste Cloud para visualizar e sincronizar dispositivos neste navegador.",
  },
  zh: {
    clipboard: "剪贴板",
    file_drag_not_supported: "暂不支持文件拖拽",
    file_content_not_saved: "超过 1 MB 的文件仅记录元信息，未保存文件内容",
    no_matching_items: "没有匹配的记录",
    desktop_app_active: "桌面端正在运行，浏览器扩展已暂停",
    time: "时间",
    get_native_app: "下载桌面客户端",
    empty_clipboard_desc: "复制文本、链接、图片或文件后将自动保存在这里",
    cloud_devices_placeholder_desc:
      "登录 CrossPaste Cloud 账号即可在浏览器中查看并跨设备云同步剪贴板。",
  },
  zh_hant: {
    clipboard: "剪貼簿",
    file_drag_not_supported: "暫不支援檔案拖曳",
    file_content_not_saved: "超過 1 MB 的檔案僅記錄中繼資料，未儲存檔案內容",
    no_matching_items: "沒有符合的紀錄",
    desktop_app_active: "桌面端正在執行，瀏覽器擴充功能已暫停",
    time: "時間",
    get_native_app: "下載桌面用戶端",
    empty_clipboard_desc: "複製文字、連結、圖片或檔案後將自動儲存在這裡",
    cloud_devices_placeholder_desc:
      "登入 CrossPaste Cloud 帳號即可在瀏覽器中檢視並跨裝置雲端同步剪貼簿。",
  },
};
