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
    open_crosspaste_title: "Open CrossPaste",
    desktop_conflict_tooltip_cloud_risk:
      "CrossPaste: Native desktop app detected — extension cloud upload paused to avoid duplicate uploads",
    desktop_conflict_tooltip_local:
      "CrossPaste: Native desktop app is running — extension capture paused",
    desktop_conflict_tooltip_heuristic:
      "CrossPaste: Possible duplicate cloud upload from this PC — extension upload paused",
    desktop_conflict_tooltip_override:
      "CrossPaste: Desktop app detected, but extension sync override is active (duplicate cloud uploads may occur)",
    desktop_conflict_notif_cloud_title: "Duplicate Cloud Upload Prevented",
    desktop_conflict_notif_cloud_body:
      "CrossPaste desktop app is running on this PC. Extension capture and cloud upload have been paused to avoid duplicate uploads and extra cloud storage usage.",
    desktop_conflict_notif_override_title:
      "Desktop App Detected — Duplicate Upload Risk",
    desktop_conflict_notif_override_body:
      "CrossPaste desktop app is running on this PC while extension sync override is enabled. Running both will upload duplicate clipboard items to CrossPaste Cloud.",
    desktop_conflict_notif_local_title: "CrossPaste Desktop App Detected",
    desktop_conflict_notif_local_body:
      "CrossPaste desktop app is running on this PC. Extension clipboard capture has been paused to avoid duplicate uploads; sync resumes automatically when the desktop app exits.",
    desktop_conflict_notif_local_override_title:
      "CrossPaste Desktop App Running — Extension Still Syncing",
    desktop_conflict_notif_local_override_body:
      "CrossPaste desktop app is running on this PC while manual sync override is active. The extension is still capturing the clipboard and may create duplicate cloud uploads.",
    desktop_conflict_notif_heuristic_title: "Possible Duplicate Cloud Upload Detected",
    desktop_conflict_notif_heuristic_body:
      "Received the same clipboard item from \"%s\" on this OS within seconds. Extension upload has been paused to prevent duplicate cloud items.",
    desktop_conflict_notif_heuristic_override_title:
      "Possible Duplicate Cloud Upload — Extension Still Syncing",
    desktop_conflict_notif_heuristic_override_body:
      "Received the same clipboard item from \"%s\" on this OS within seconds. Because manual sync override is enabled, the extension is still uploading and may create duplicates.",
    desktop_conflict_banner_cloud_title:
      "Native desktop app detected — duplicate cloud upload risk",
    desktop_conflict_banner_cloud_desc:
      "CrossPaste desktop app is running on this PC. Running both will upload duplicate clipboard data to CrossPaste Cloud, consuming extra cloud storage and device slots.",
    desktop_conflict_banner_cloud_diff_account:
      "CrossPaste desktop app is running with Cloud Sync on a different account. Running both monitors the same clipboard and uploads duplicate items.",
    desktop_conflict_banner_local_title:
      "CrossPaste desktop app is running on this PC",
    desktop_conflict_banner_local_desc:
      "To avoid listening to the same clipboard twice or uploading duplicate items to CrossPaste Cloud, the extension has paused capture and upload.",
    desktop_conflict_banner_local_desc_override:
      "CrossPaste desktop app is running on this PC while manual override is enabled. The extension is still capturing clipboard items and may upload duplicates if desktop Cloud Sync is active.",
    desktop_conflict_banner_heuristic_title:
      "Possible duplicate cloud upload from this PC",
    desktop_conflict_banner_heuristic_desc:
      "Received an identical clipboard item from same-OS device \"%s\" within seconds. If it is CrossPaste Desktop on this PC, running both causes duplicate cloud uploads.",
    desktop_conflict_status_paused_readonly:
      "Extension capture & upload paused (you can still browse, search, and copy history). Sync resumes automatically after exiting the native desktop app.",
    desktop_conflict_status_heuristic_paused_readonly:
      "Extension capture & upload paused (you can still browse, search, and copy history). Without Native Messaging, exit the desktop app and click \"Desktop closed — resume\", or ignore this device if it is another PC.",
    desktop_conflict_status_override_active:
      "Manual override active — extension is still syncing alongside the desktop app and may create duplicate cloud entries.",
    desktop_conflict_ignore_other_pc: "This is another PC (ignore)",
    desktop_conflict_dismiss_heuristic: "Desktop closed — resume",
    desktop_conflict_restore_protection: "Pause extension sync (Recommended)",
    desktop_conflict_allow_anyway_action:
      "Continue syncing in extension anyway…",
    desktop_conflict_confirm_title: "Continue syncing in the extension?",
    desktop_conflict_confirm_body:
      "Running both CrossPaste Desktop and this Chrome extension on the same PC will capture every copy twice and upload duplicate items to CrossPaste Cloud, wasting cloud storage, Fair Use quota, and device slots.",
    desktop_conflict_auto_resume_hint:
      "Recommended: keep extension sync paused while the native desktop app is running. Extension sync automatically resumes once you exit the desktop app.",
    desktop_conflict_heuristic_resume_hint:
      "Recommended: keep extension sync paused while the desktop app is running on this PC. Without Native Messaging, exit the desktop app and click \"Desktop closed — resume\" in the banner (or ignore the device if it is another PC).",
    desktop_conflict_confirm_cancel: "Keep paused (Recommended)",
    desktop_conflict_confirm_proceed: "Continue anyway (may duplicate)",
    desktop_conflict_settings_section: "Same-PC Desktop Protection",
    desktop_conflict_settings_status_clear: "No native desktop app detected",
    desktop_conflict_settings_status_cloud_paused:
      "Desktop app running — cloud upload paused to prevent duplicates",
    desktop_conflict_settings_status_local_paused:
      "Desktop app running — extension capture paused",
    desktop_conflict_settings_status_heuristic_paused:
      "Suspected duplicate upload — extension upload paused",
    desktop_conflict_settings_status_override:
      "Desktop app detected — manual override active (duplicate risk)",
    desktop_conflict_override_toggle_label:
      "Continue syncing in extension (may cause duplicate uploads)",
    desktop_conflict_override_toggle_desc:
      "Off by default. Only enable if you understand running both can upload duplicate clipboard items.",
    desktop_conflict_ignored_devices_title: "Ignored same-OS computers",
    desktop_conflict_remove_ignored: "Remove",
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
    open_crosspaste_title: "CrossPaste öffnen",
    desktop_conflict_tooltip_cloud_risk:
      "CrossPaste: Native Desktop-App erkannt — Cloud-Upload der Erweiterung pausiert, um doppelte Uploads zu vermeiden",
    desktop_conflict_tooltip_local:
      "CrossPaste: Native Desktop-App läuft — Erfassung der Erweiterung pausiert",
    desktop_conflict_tooltip_heuristic:
      "CrossPaste: Möglicher doppelter Cloud-Upload auf diesem PC — Upload der Erweiterung pausiert",
    desktop_conflict_tooltip_override:
      "CrossPaste: Desktop-App erkannt, aber Erweiterungs-Sync manuell aktiviert (doppelte Uploads möglich)",
    desktop_conflict_notif_cloud_title: "Doppelter Cloud-Upload verhindert",
    desktop_conflict_notif_cloud_body:
      "Die CrossPaste Desktop-App läuft auf diesem PC. Erfassung und Cloud-Upload der Erweiterung wurden pausiert, um doppelte Uploads und zusätzlichen Speicherverbrauch zu vermeiden.",
    desktop_conflict_notif_override_title:
      "Desktop-App erkannt — Risiko doppelter Uploads",
    desktop_conflict_notif_override_body:
      "Die CrossPaste Desktop-App läuft auf diesem PC, während die manuelle Sync-Ausnahme der Erweiterung aktiv ist. Gleichzeitige Nutzung führt zu doppelten Cloud-Uploads.",
    desktop_conflict_notif_local_title: "CrossPaste Desktop-App erkannt",
    desktop_conflict_notif_local_body:
      "Die CrossPaste Desktop-App läuft auf diesem PC. Die Erweiterung wurde pausiert, um doppelte Uploads zu vermeiden; sie setzt nach Beenden der Desktop-App automatisch fort.",
    desktop_conflict_notif_local_override_title:
      "Desktop-App aktiv — Erweiterung synchronisiert weiter",
    desktop_conflict_notif_local_override_body:
      "Die CrossPaste Desktop-App läuft auf diesem PC bei aktiver manueller Sync-Ausnahme. Die Erweiterung erfasst weiterhin die Zwischenablage und kann doppelte Cloud-Uploads erzeugen.",
    desktop_conflict_notif_heuristic_title: "Möglicher doppelter Cloud-Upload erkannt",
    desktop_conflict_notif_heuristic_body:
      "Derselbe Zwischenablage-Eintrag kam innerhalb weniger Sekunden von „%s“ mit demselben OS. Der Upload der Erweiterung wurde pausiert.",
    desktop_conflict_notif_heuristic_override_title:
      "Möglicher doppelter Cloud-Upload — Erweiterung synchronisiert weiter",
    desktop_conflict_notif_heuristic_override_body:
      "Derselbe Zwischenablage-Eintrag kam innerhalb weniger Sekunden von „%s“ mit demselben OS. Durch die manuelle Ausnahme lädt die Erweiterung weiter hoch und kann Duplikate erzeugen.",
    desktop_conflict_banner_cloud_title:
      "Native Desktop-App erkannt — Risiko doppelter Cloud-Uploads",
    desktop_conflict_banner_cloud_desc:
      "Auf diesem PC läuft bereits die CrossPaste Desktop-App. Gleichzeitiger Betrieb lädt Einträge doppelt in CrossPaste Cloud hoch und belegt zusätzlichen Speicherplatz sowie Geräteplätze.",
    desktop_conflict_banner_cloud_diff_account:
      "Die CrossPaste Desktop-App läuft mit Cloud-Sync in einem anderen Konto. Gleichzeitiger Betrieb erfasst dieselbe Zwischenablage doppelt.",
    desktop_conflict_banner_local_title:
      "CrossPaste Desktop-App läuft auf diesem PC",
    desktop_conflict_banner_local_desc:
      "Um doppelte Überwachung und doppelte Cloud-Uploads zu vermeiden, wurden Erfassung und Upload der Erweiterung automatisch pausiert.",
    desktop_conflict_banner_local_desc_override:
      "Die CrossPaste Desktop-App läuft auf diesem PC, während die manuelle Ausnahme aktiv ist. Die Erweiterung überwacht weiterhin die Zwischenablage und kann bei aktivem Desktop-Cloud-Sync Duplikate hochladen.",
    desktop_conflict_banner_heuristic_title:
      "Möglicher doppelter Cloud-Upload von diesem PC",
    desktop_conflict_banner_heuristic_desc:
      "Innerhalb weniger Sekunden wurde ein identischer Eintrag vom Gerät „%s“ mit demselben Betriebssystem empfangen. Läuft dort CrossPaste Desktop auf diesem PC, entstehen doppelte Cloud-Uploads.",
    desktop_conflict_status_paused_readonly:
      "Erfassung & Upload pausiert (Verlauf bleibt les-, durchsuch- und kopierbar). Nach Beenden der Desktop-App wird die Synchronisierung automatisch fortgesetzt.",
    desktop_conflict_status_heuristic_paused_readonly:
      "Erfassung & Upload pausiert (Verlauf bleibt les-, durchsuch- und kopierbar). Ohne Native Messaging beenden Sie die Desktop-App und klicken auf „Desktop beendet — fortsetzen“, oder ignorieren Sie ein anderes Gerät.",
    desktop_conflict_status_override_active:
      "Manuelle Ausnahme aktiv — die Erweiterung synchronisiert weiter parallel zur Desktop-App und kann doppelte Cloud-Einträge erzeugen.",
    desktop_conflict_ignore_other_pc: "Das ist ein anderer PC (ignorieren)",
    desktop_conflict_dismiss_heuristic: "Desktop beendet — fortsetzen",
    desktop_conflict_restore_protection: "Erweiterungs-Sync pausieren (Empfohlen)",
    desktop_conflict_allow_anyway_action: "Trotzdem in der Erweiterung synchronisieren…",
    desktop_conflict_confirm_title: "Trotzdem in der Erweiterung synchronisieren?",
    desktop_conflict_confirm_body:
      "Wenn CrossPaste Desktop und diese Chrome-Erweiterung gleichzeitig auf demselben PC laufen, wird jeder Kopiervorgang doppelt in CrossPaste Cloud hochgeladen und verbraucht zusätzlichen Speicherplatz, Fair-Use-Kontingent und Geräteplätze.",
    desktop_conflict_auto_resume_hint:
      "Empfohlen: Lassen Sie die Erweiterung pausiert, solange die Desktop-App läuft. Nach dem Beenden der Desktop-App wird die Synchronisierung automatisch fortgesetzt.",
    desktop_conflict_heuristic_resume_hint:
      "Empfohlen: Lassen Sie die Erweiterung pausiert, solange die Desktop-App auf diesem PC läuft. Ohne Native Messaging klicken Sie nach dem Schließen im Banner auf „Desktop beendet — fortsetzen“ (oder ignorieren Sie einen anderen PC).",
    desktop_conflict_confirm_cancel: "Pausiert lassen (Empfohlen)",
    desktop_conflict_confirm_proceed: "Trotzdem fortsetzen (Duplikate möglich)",
    desktop_conflict_settings_section: "Schutz bei gleicher Desktop-App",
    desktop_conflict_settings_status_clear: "Keine native Desktop-App erkannt",
    desktop_conflict_settings_status_cloud_paused:
      "Desktop-App aktiv — Cloud-Upload zum Duplikatschutz pausiert",
    desktop_conflict_settings_status_local_paused:
      "Desktop-App aktiv — Erweiterungserfassung pausiert",
    desktop_conflict_settings_status_heuristic_paused:
      "Verdacht auf doppelten Upload — Erweiterungs-Upload pausiert",
    desktop_conflict_settings_status_override:
      "Desktop-App erkannt — manuelle Ausnahme aktiv (Duplikatrisiko)",
    desktop_conflict_override_toggle_label:
      "Weiter in Erweiterung synchronisieren (kann doppelte Uploads erzeugen)",
    desktop_conflict_override_toggle_desc:
      "Standardmäßig deaktiviert. Nur aktivieren, wenn Ihnen das Risiko doppelter Cloud-Uploads bewusst ist.",
    desktop_conflict_ignored_devices_title: "Ignorierte Computer mit gleichem OS",
    desktop_conflict_remove_ignored: "Entfernen",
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
    open_crosspaste_title: "Abrir CrossPaste",
    desktop_conflict_tooltip_cloud_risk:
      "CrossPaste: App de escritorio detectada — carga en la nube pausada para evitar duplicados",
    desktop_conflict_tooltip_local:
      "CrossPaste: La app de escritorio está en ejecución — captura de extensión en pausa",
    desktop_conflict_tooltip_heuristic:
      "CrossPaste: Posible carga duplicada en la nube desde este equipo — carga pausada",
    desktop_conflict_tooltip_override:
      "CrossPaste: App de escritorio detectada con sincronización forzada en la extensión (riesgo de duplicados)",
    desktop_conflict_notif_cloud_title: "Carga duplicada en la nube evitada",
    desktop_conflict_notif_cloud_body:
      "CrossPaste de escritorio está activo en este equipo. Se pausaron la captura y la carga en la nube de la extensión para evitar duplicados y gasto extra de espacio.",
    desktop_conflict_notif_override_title:
      "App de escritorio detectada — riesgo de duplicados",
    desktop_conflict_notif_override_body:
      "CrossPaste de escritorio está activo mientras la sincronización manual de la extensión sigue habilitada. Ejecutar ambos subirá elementos duplicados a la nube.",
    desktop_conflict_notif_local_title: "App de escritorio CrossPaste detectada",
    desktop_conflict_notif_local_body:
      "CrossPaste de escritorio está activo en este equipo. La extensión se pausó para evitar cargas duplicadas y se reanudará automáticamente al cerrar la app de escritorio.",
    desktop_conflict_notif_local_override_title:
      "App de escritorio activa — la extensión sigue sincronizando",
    desktop_conflict_notif_local_override_body:
      "CrossPaste de escritorio está activo con la excepción manual habilitada. La extensión sigue leyendo el portapapeles y puede generar cargas duplicadas en la nube.",
    desktop_conflict_notif_heuristic_title: "Posible carga duplicada en la nube",
    desktop_conflict_notif_heuristic_body:
      "Se recibió el mismo elemento desde \"%s\" en este sistema en pocos segundos. Se pausó la carga de la extensión para evitar duplicados.",
    desktop_conflict_notif_heuristic_override_title:
      "Posible carga duplicada — la extensión sigue sincronizando",
    desktop_conflict_notif_heuristic_override_body:
      "Se recibió el mismo elemento desde \"%s\" en este sistema en pocos segundos. Con la excepción manual activa, la extensión sigue subiendo y puede crear duplicados.",
    desktop_conflict_banner_cloud_title:
      "App de escritorio detectada — riesgo de cargas duplicadas en la nube",
    desktop_conflict_banner_cloud_desc:
      "La app nativa CrossPaste ya está activa en este equipo. Ejecutar ambas subirá datos duplicados a CrossPaste Cloud y consumirá espacio y cupo de dispositivos extra.",
    desktop_conflict_banner_cloud_diff_account:
      "La app de escritorio está activa con sincronización en la nube en otra cuenta. Ejecutar ambas supervisa el mismo portapapeles y sube duplicados.",
    desktop_conflict_banner_local_title:
      "La app de escritorio CrossPaste está activa en este equipo",
    desktop_conflict_banner_local_desc:
      "Para evitar duplicar la lectura del portapapeles o subir datos duplicados a CrossPaste Cloud, la extensión pausó la captura y la carga.",
    desktop_conflict_banner_local_desc_override:
      "La app de escritorio CrossPaste está activa mientras la excepción manual está habilitada. La extensión sigue capturando el portapapeles y puede subir duplicados si la nube de escritorio está activa.",
    desktop_conflict_banner_heuristic_title:
      "Posible carga duplicada en la nube desde este equipo",
    desktop_conflict_banner_heuristic_desc:
      "Se recibió un elemento idéntico del dispositivo \"%s\" con el mismo sistema operativo en segundos. Si es CrossPaste de escritorio en este equipo, ambos subirán duplicados.",
    desktop_conflict_status_paused_readonly:
      "Captura y carga pausadas (aún puedes ver, buscar y copiar el historial). La sincronización se reanuda automáticamente al cerrar la app de escritorio.",
    desktop_conflict_status_heuristic_paused_readonly:
      "Captura y carga pausadas (aún puedes ver, buscar y copiar el historial). Sin Native Messaging, cierra la app de escritorio y pulsa «App cerrada — reanudar», o ignora este dispositivo si es otro equipo.",
    desktop_conflict_status_override_active:
      "Excepción manual activa — la extensión sigue sincronizando junto a la app de escritorio y puede crear registros duplicados en la nube.",
    desktop_conflict_ignore_other_pc: "Es otro equipo (ignorar)",
    desktop_conflict_dismiss_heuristic: "App cerrada — reanudar",
    desktop_conflict_restore_protection: "Pausar sincronización (Recomendado)",
    desktop_conflict_allow_anyway_action:
      "Seguir sincronizando en la extensión de todos modos…",
    desktop_conflict_confirm_title: "¿Seguir sincronizando en la extensión?",
    desktop_conflict_confirm_body:
      "Ejecutar CrossPaste de escritorio y esta extensión de Chrome en el mismo equipo subirá cada copia dos veces a CrossPaste Cloud, consumiendo almacenamiento, cuota Fair Use y cupo de dispositivos adicionales.",
    desktop_conflict_auto_resume_hint:
      "Recomendado: mantén la extensión en pausa mientras la app de escritorio esté abierta. Se reanudará automáticamente al cerrarla.",
    desktop_conflict_heuristic_resume_hint:
      "Recomendado: mantén la extensión en pausa mientras la app de escritorio esté abierta en este equipo. Sin Native Messaging, al cerrarla pulsa «App cerrada — reanudar» en el aviso (o ignora el dispositivo si es otro equipo).",
    desktop_conflict_confirm_cancel: "Mantener en pausa (Recomendado)",
    desktop_conflict_confirm_proceed: "Continuar de todos modos (puede duplicar)",
    desktop_conflict_settings_section: "Protección frente a la app de escritorio",
    desktop_conflict_settings_status_clear: "No se detectó app de escritorio nativa",
    desktop_conflict_settings_status_cloud_paused:
      "App de escritorio activa — carga en la nube pausada para evitar duplicados",
    desktop_conflict_settings_status_local_paused:
      "App de escritorio activa — captura de la extensión pausada",
    desktop_conflict_settings_status_heuristic_paused:
      "Posible carga duplicada — carga de la extensión pausada",
    desktop_conflict_settings_status_override:
      "App de escritorio detectada — excepción manual activa (riesgo de duplicados)",
    desktop_conflict_override_toggle_label:
      "Seguir sincronizando en la extensión (puede generar cargas duplicadas)",
    desktop_conflict_override_toggle_desc:
      "Desactivado por defecto. Actívalo solo si aceptas el riesgo de subir elementos duplicados.",
    desktop_conflict_ignored_devices_title: "Otros equipos ignorados (mismo SO)",
    desktop_conflict_remove_ignored: "Quitar",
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
    open_crosspaste_title: "باز کردن CrossPaste",
    desktop_conflict_tooltip_cloud_risk:
      "CrossPaste: برنامه بومی دسکتاپ شناسایی شد — بارگذاری ابری افزونه برای جلوگیری از تکرار متوقف شد",
    desktop_conflict_tooltip_local:
      "CrossPaste: برنامه بومی دسکتاپ در حال اجرا است — دریافت کلیپ‌بورد افزونه متوقف شد",
    desktop_conflict_tooltip_heuristic:
      "CrossPaste: احتمال بارگذاری تکراری ابری از این رایانه — بارگذاری افزونه متوقف شد",
    desktop_conflict_tooltip_override:
      "CrossPaste: برنامه دسکتاپ فعال است اما ادامه همگام‌سازی افزونه به‌صورت دستی روشن شده (خطر تکرار)",
    desktop_conflict_notif_cloud_title: "از بارگذاری تکراری ابری جلوگیری شد",
    desktop_conflict_notif_cloud_body:
      "برنامه دسکتاپ CrossPaste روی این رایانه فعال است. دریافت و بارگذاری ابری افزونه متوقف شد تا از تکرار و مصرف اضافی فضای ابری جلوگیری شود.",
    desktop_conflict_notif_override_title:
      "برنامه دسکتاپ شناسایی شد — خطر بارگذاری تکراری",
    desktop_conflict_notif_override_body:
      "برنامه دسکتاپ CrossPaste همراه با گزینه ادامه همگام‌سازی افزونه فعال است. اجرای هم‌زمان باعث بارگذاری تکراری در فضای ابری می‌شود.",
    desktop_conflict_notif_local_title: "برنامه دسکتاپ CrossPaste شناسایی شد",
    desktop_conflict_notif_local_body:
      "برنامه دسکتاپ CrossPaste روی این رایانه فعال است. افزونه برای جلوگیری از بارگذاری تکراری متوقف شد و پس از بستن برنامه دسکتاپ خودکار ادامه می‌یابد.",
    desktop_conflict_notif_local_override_title:
      "برنامه دسکتاپ فعال است — افزونه همچنان همگام‌سازی می‌کند",
    desktop_conflict_notif_local_override_body:
      "برنامه دسکتاپ CrossPaste با گزینه دستی ادامه همگام‌سازی فعال است. افزونه همچنان کلیپ‌بورد را می‌گیرد و ممکن است بارگذاری تکراری ایجاد شود.",
    desktop_conflict_notif_heuristic_title: "احتمال بارگذاری تکراری ابری شناسایی شد",
    desktop_conflict_notif_heuristic_body:
      "مورد مشابهی ظرف چند ثانیه از دستگاه «%s» با همین سیستم‌عامل دریافت شد. بارگذاری افزونه برای جلوگیری از تکرار متوقف شد.",
    desktop_conflict_notif_heuristic_override_title:
      "احتمال بارگذاری تکراری — افزونه همچنان همگام‌سازی می‌کند",
    desktop_conflict_notif_heuristic_override_body:
      "مورد مشابهی ظرف چند ثانیه از دستگاه «%s» با همین سیستم‌عامل دریافت شد. به دلیل فعال بودن اجازه دستی، افزونه همچنان بارگذاری می‌کند و ممکن است رکورد تکراری بسازد.",
    desktop_conflict_banner_cloud_title:
      "برنامه بومی دسکتاپ شناسایی شد — خطر بارگذاری تکراری ابری",
    desktop_conflict_banner_cloud_desc:
      "برنامه دسکتاپ CrossPaste روی این رایانه در حال اجرا است. اجرای هم‌زمان باعث بارگذاری تکراری کلیپ‌بورد در CrossPaste Cloud و مصرف اضافی فضای ابری و سهمیه دستگاه می‌شود.",
    desktop_conflict_banner_cloud_diff_account:
      "برنامه دسکتاپ CrossPaste با همگام‌سازی ابری روی حساب دیگری فعال است. اجرای هم‌زمان باعث بارگذاری تکراری هر کپی می‌شود.",
    desktop_conflict_banner_local_title:
      "برنامه دسکتاپ CrossPaste روی این رایانه در حال اجرا است",
    desktop_conflict_banner_local_desc:
      "برای جلوگیری از پایش هم‌زمان کلیپ‌بورد و بارگذاری تکراری در ابر، دریافت و بارگذاری افزونه به‌صورت خودکار متوقف شد.",
    desktop_conflict_banner_local_desc_override:
      "برنامه دسکتاپ CrossPaste در حال اجرا است و اجازه دستی ادامه همگام‌سازی روشن است. افزونه همچنان کلیپ‌بورد را می‌گیرد و در صورت فعال بودن همگام‌سازی ابری دسکتاپ ممکن است تکرار رخ دهد.",
    desktop_conflict_banner_heuristic_title:
      "احتمال بارگذاری تکراری ابری از همین رایانه",
    desktop_conflict_banner_heuristic_desc:
      "مورد مشابهی ظرف چند ثانیه از دستگاه «%s» با همین سیستم‌عامل دریافت شد. اگر همان برنامه دسکتاپ روی این رایانه است، اجرای هم‌زمان باعث بارگذاری تکراری می‌شود.",
    desktop_conflict_status_paused_readonly:
      "دریافت و بارگذاری متوقف است (همچنان می‌توانید تاریخچه را ببینید، جست‌وجو و کپی کنید). پس از خروج از برنامه دسکتاپ به‌طور خودکار ادامه می‌یابد.",
    desktop_conflict_status_heuristic_paused_readonly:
      "دریافت و بارگذاری متوقف است (همچنان می‌توانید تاریخچه را ببینید، جست‌وجو و کپی کنید). بدون Native Messaging، پس از بستن برنامه دسکتاپ روی «دسکتاپ بسته شد — ادامه بده» بزنید یا اگر رایانه دیگری است آن را نادیده بگیرید.",
    desktop_conflict_status_override_active:
      "اجازه دستی فعال است — افزونه هم‌زمان با برنامه دسکتاپ همگام‌سازی می‌کند و ممکن است رکوردهای ابری تکراری ایجاد شود.",
    desktop_conflict_ignore_other_pc: "این رایانه دیگری است (نادیده بگیر)",
    desktop_conflict_dismiss_heuristic: "دسکتاپ بسته شد — ادامه بده",
    desktop_conflict_restore_protection: "توقف همگام‌سازی افزونه (پیشنهادی)",
    desktop_conflict_allow_anyway_action: "ادامه همگام‌سازی در افزونه با وجود خطر…",
    desktop_conflict_confirm_title: "ادامه همگام‌سازی در افزونه؟",
    desktop_conflict_confirm_body:
      "اجرای هم‌زمان برنامه دسکتاپ CrossPaste و این افزونه کروم روی یک رایانه باعث می‌شود هر کپی دوبار به CrossPaste Cloud بارگذاری شود و فضای ابری، سهمیه Fair Use و ظرفیت دستگاه را هدر دهد.",
    desktop_conflict_auto_resume_hint:
      "پیشنهادی: تا زمان باز بودن برنامه بومی دسکتاپ، افزونه را متوقف نگه دارید. پس از خروج از برنامه دسکتاپ، همگام‌سازی افزونه به‌طور خودکار از سر گرفته می‌شود.",
    desktop_conflict_heuristic_resume_hint:
      "پیشنهادی: تا زمان اجرای برنامه دسکتاپ روی این رایانه، افزونه را متوقف نگه دارید. بدون Native Messaging، پس از بستن برنامه دسکتاپ در نوار هشدار روی «دسکتاپ بسته شد — ادامه بده» کلیک کنید (یا اگر رایانه دیگری است آن را نادیده بگیرید).",
    desktop_conflict_confirm_cancel: "متوقف بماند (پیشنهادی)",
    desktop_conflict_confirm_proceed: "ادامه بده (احتمال تکرار)",
    desktop_conflict_settings_section: "محافظت در برابر برنامه دسکتاپ هم‌رایانه",
    desktop_conflict_settings_status_clear: "برنامه بومی دسکتاپ شناسایی نشد",
    desktop_conflict_settings_status_cloud_paused:
      "برنامه دسکتاپ فعال است — بارگذاری ابری برای جلوگیری از تکرار متوقف شد",
    desktop_conflict_settings_status_local_paused:
      "برنامه دسکتاپ فعال است — دریافت افزونه متوقف شد",
    desktop_conflict_settings_status_heuristic_paused:
      "مشکوک به بارگذاری تکراری — بارگذاری افزونه متوقف شد",
    desktop_conflict_settings_status_override:
      "برنامه دسکتاپ شناسایی شد — اجازه دستی فعال است (خطر تکرار)",
    desktop_conflict_override_toggle_label:
      "ادامه همگام‌سازی در افزونه (ممکن است بارگذاری تکراری ایجاد شود)",
    desktop_conflict_override_toggle_desc:
      "به‌طور پیش‌فرض خاموش است. فقط در صورت آگاهی از خطر بارگذاری تکراری فعال کنید.",
    desktop_conflict_ignored_devices_title: "رایانه‌های نادیده‌گرفته‌شده با همین سیستم‌عامل",
    desktop_conflict_remove_ignored: "حذف",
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
    open_crosspaste_title: "Ouvrir CrossPaste",
    desktop_conflict_tooltip_cloud_risk:
      "CrossPaste : App bureau détectée — envoi cloud de l'extension en pause pour éviter les doublons",
    desktop_conflict_tooltip_local:
      "CrossPaste : App bureau active — capture de l'extension en pause",
    desktop_conflict_tooltip_heuristic:
      "CrossPaste : Doublon cloud possible depuis cet ordinateur — envoi en pause",
    desktop_conflict_tooltip_override:
      "CrossPaste : App bureau détectée mais synchronisation forcée dans l'extension (risque de doublons)",
    desktop_conflict_notif_cloud_title: "Envoi cloud en double évité",
    desktop_conflict_notif_cloud_body:
      "L'application de bureau CrossPaste tourne sur cet ordinateur. La capture et l'envoi cloud de l'extension ont été mis en pause pour éviter les doublons et le stockage superflu.",
    desktop_conflict_notif_override_title:
      "App de bureau détectée — risque d'envois en double",
    desktop_conflict_notif_override_body:
      "L'application de bureau CrossPaste tourne alors que la dérogation de l'extension est activée. Les deux enverront des doublons vers CrossPaste Cloud.",
    desktop_conflict_notif_local_title: "Application de bureau CrossPaste détectée",
    desktop_conflict_notif_local_body:
      "CrossPaste est actif sur cet ordinateur. La capture de l'extension est en pause pour éviter les doublons et reprendra automatiquement à la fermeture de l'app bureau.",
    desktop_conflict_notif_local_override_title:
      "App de bureau active — l'extension synchronise toujours",
    desktop_conflict_notif_local_override_body:
      "L'application de bureau CrossPaste tourne tandis que la dérogation manuelle est active. L'extension continue de capturer le presse-papiers et peut créer des doublons cloud.",
    desktop_conflict_notif_heuristic_title: "Envoi cloud en double suspecté",
    desktop_conflict_notif_heuristic_body:
      "Un élément identique a été reçu de « %s » sur le même OS en quelques secondes. L'envoi de l'extension a été mis en pause.",
    desktop_conflict_notif_heuristic_override_title:
      "Doublon cloud suspecté — l'extension synchronise toujours",
    desktop_conflict_notif_heuristic_override_body:
      "Un élément identique a été reçu de « %s » sur le même OS en quelques secondes. Avec la dérogation manuelle active, l'extension continue d'envoyer et peut créer des doublons.",
    desktop_conflict_banner_cloud_title:
      "App de bureau détectée — risque d'envois cloud en double",
    desktop_conflict_banner_cloud_desc:
      "L'application native CrossPaste fonctionne sur cet ordinateur. Exécuter les deux enverra des doublons vers CrossPaste Cloud et consommera plus d'espace et de quotas d'appareils.",
    desktop_conflict_banner_cloud_diff_account:
      "L'application de bureau synchronise sur un autre compte Cloud. Exécuter les deux surveille le même presse-papiers et crée des envois en double.",
    desktop_conflict_banner_local_title:
      "L'application de bureau CrossPaste fonctionne sur cet ordinateur",
    desktop_conflict_banner_local_desc:
      "Pour éviter une double écoute du presse-papiers ou des envois cloud en double, la capture et l'envoi de l'extension ont été mis en pause.",
    desktop_conflict_banner_local_desc_override:
      "L'application de bureau CrossPaste tourne alors que la dérogation manuelle est active. L'extension continue de capturer le presse-papiers et peut envoyer des doublons si le Cloud bureau est actif.",
    desktop_conflict_banner_heuristic_title:
      "Envoi cloud en double suspecté sur cet ordinateur",
    desktop_conflict_banner_heuristic_desc:
      "Un élément identique a été reçu de l'appareil « %s » sous le même OS en quelques secondes. S'il s'agit de CrossPaste sur ce PC, exécuter les deux crée des doublons.",
    desktop_conflict_status_paused_readonly:
      "Capture et envoi en pause (consultation, recherche et copie toujours disponibles). La synchronisation reprend automatiquement à la fermeture de l'app bureau.",
    desktop_conflict_status_heuristic_paused_readonly:
      "Capture et envoi en pause (consultation, recherche et copie toujours disponibles). Sans Native Messaging, fermez l'app bureau puis cliquez sur « App fermée — reprendre », ou ignorez cet appareil s'il s'agit d'un autre PC.",
    desktop_conflict_status_override_active:
      "Dérogation manuelle active — l'extension continue de synchroniser en parallèle de l'app bureau et peut créer des doublons cloud.",
    desktop_conflict_ignore_other_pc: "C'est un autre PC (ignorer)",
    desktop_conflict_dismiss_heuristic: "App fermée — reprendre",
    desktop_conflict_restore_protection: "Mettre en pause l'extension (Recommandé)",
    desktop_conflict_allow_anyway_action:
      "Continuer à synchroniser dans l'extension…",
    desktop_conflict_confirm_title: "Continuer à synchroniser dans l'extension ?",
    desktop_conflict_confirm_body:
      "Exécuter CrossPaste Desktop et cette extension Chrome sur le même ordinateur enverra chaque copie en double vers CrossPaste Cloud, consommant plus de stockage, de quota Fair Use et d'emplacements d'appareils.",
    desktop_conflict_auto_resume_hint:
      "Recommandé : laissez l'extension en pause tant que l'app bureau tourne. Elle reprendra automatiquement dès sa fermeture.",
    desktop_conflict_heuristic_resume_hint:
      "Recommandé : laissez l'extension en pause tant que l'app bureau tourne sur ce PC. Sans Native Messaging, cliquez sur « App fermée — reprendre » dans la bannière après fermeture (ou ignorez l'appareil s'il s'agit d'un autre PC).",
    desktop_conflict_confirm_cancel: "Rester en pause (Recommandé)",
    desktop_conflict_confirm_proceed: "Continuer quand même (doublons possibles)",
    desktop_conflict_settings_section: "Protection app bureau sur ce PC",
    desktop_conflict_settings_status_clear: "Aucune app de bureau détectée",
    desktop_conflict_settings_status_cloud_paused:
      "App bureau active — envoi cloud en pause contre les doublons",
    desktop_conflict_settings_status_local_paused:
      "App bureau active — capture de l'extension en pause",
    desktop_conflict_settings_status_heuristic_paused:
      "Doublon suspecté — envoi de l'extension en pause",
    desktop_conflict_settings_status_override:
      "App bureau détectée — dérogation active (risque de doublons)",
    desktop_conflict_override_toggle_label:
      "Continuer la synchronisation dans l'extension (risque de doublons)",
    desktop_conflict_override_toggle_desc:
      "Désactivé par défaut. Activez uniquement si vous acceptez le risque d'envois en double.",
    desktop_conflict_ignored_devices_title: "Autres ordinateurs ignorés (même OS)",
    desktop_conflict_remove_ignored: "Retirer",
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
    open_crosspaste_title: "CrossPaste を開く",
    desktop_conflict_tooltip_cloud_risk:
      "CrossPaste: デスクトップアプリ検出 — 重複アップロード防止のため拡張のクラウド同期を一時停止中",
    desktop_conflict_tooltip_local:
      "CrossPaste: デスクトップアプリ実行中 — 拡張の取得を一時停止中",
    desktop_conflict_tooltip_heuristic:
      "CrossPaste: 同一PCからの重複クラウドアップロードの可能性 — 一時停止中",
    desktop_conflict_tooltip_override:
      "CrossPaste: デスクトップアプリ検出中ですが拡張の同期が強制有効です（重複アップロードの恐れ）",
    desktop_conflict_notif_cloud_title: "クラウド重複アップロードを防止しました",
    desktop_conflict_notif_cloud_body:
      "このPCで CrossPaste デスクトップアプリが実行中です。重複アップロードとクラウド容量の消費を防ぐため、拡張機能の取得とアップロードを一時停止しました。",
    desktop_conflict_notif_override_title:
      "デスクトップアプリ検出 — 重複アップロードの危険",
    desktop_conflict_notif_override_body:
      "このPCで CrossPaste デスクトップアプリが実行中で、拡張機能の手動同期も有効です。同時実行により重複データがクラウドにアップロードされます。",
    desktop_conflict_notif_local_title: "CrossPaste デスクトップアプリを検出しました",
    desktop_conflict_notif_local_body:
      "このPCで CrossPaste デスクトップアプリが実行中です。重複アップロードを防ぐため拡張機能を一時停止しました。デスクトップアプリ終了後に自動で再開します。",
    desktop_conflict_notif_local_override_title:
      "デスクトップ実行中 — 拡張機能は同期を継続中",
    desktop_conflict_notif_local_override_body:
      "このPCで CrossPaste デスクトップアプリが実行中ですが、手動許可が有効なため拡張機能はクリップボード監視を継続しており、重複アップロードが発生する可能性があります。",
    desktop_conflict_notif_heuristic_title: "クラウド重複アップロードの可能性を検出",
    desktop_conflict_notif_heuristic_body:
      "同じOSのデバイス「%s」から数秒以内に同一のクリップボード項目を受信しました。重複防止のため拡張のアップロードを一時停止しました。",
    desktop_conflict_notif_heuristic_override_title:
      "重複アップロードの可能性 — 拡張機能は同期を継続中",
    desktop_conflict_notif_heuristic_override_body:
      "同じOSのデバイス「%s」から数秒以内に同一のクリップボード項目を受信しました。手動許可が有効なため拡張機能はアップロードを継続しており、重複が発生する可能性があります。",
    desktop_conflict_banner_cloud_title:
      "デスクトップアプリを検出 — クラウド重複アップロードの危険",
    desktop_conflict_banner_cloud_desc:
      "このPCで CrossPaste デスクトップアプリが実行中です。同時実行するとクラウドクリップボードへ重複アップロードされ、クラウド容量とデバイス枠を余分に消費します。",
    desktop_conflict_banner_cloud_diff_account:
      "デスクトップアプリが別アカウントでクラウド同期中です。同時実行すると同じクリップボードが両方に重複アップロードされます。",
    desktop_conflict_banner_local_title:
      "このPCで CrossPaste デスクトップアプリが実行中です",
    desktop_conflict_banner_local_desc:
      "同一クリップボードの二重監視やクラウド重複アップロードを防ぐため、拡張機能の取得とアップロードを自動停止しました。",
    desktop_conflict_banner_local_desc_override:
      "このPCで CrossPaste デスクトップアプリが実行中ですが、手動許可が有効です。拡張機能は監視を継続しており、デスクトップのクラウド同期が有効な場合は重複アップロードが発生します。",
    desktop_conflict_banner_heuristic_title:
      "このPCからの重複クラウドアップロードの可能性",
    desktop_conflict_banner_heuristic_desc:
      "同じOSのデバイス「%s」から数秒以内に同じ内容を受信しました。このPCの CrossPaste デスクトップである場合、同時実行すると重複アップロードが発生します。",
    desktop_conflict_status_paused_readonly:
      "取得とアップロードを一時停止中（履歴の閲覧・検索・コピーは可能です）。デスクトップアプリを終了すると同期が自動再開します。",
    desktop_conflict_status_heuristic_paused_readonly:
      "取得とアップロードを一時停止中（履歴の閲覧・検索・コピーは可能です）。Native Messaging 未接続のため終了を自動検知できません。デスクトップを終了後に「デスクトップを終了済み（再開）」を押すか、別PCの場合は「別のPCです（無視）」を押してください。",
    desktop_conflict_status_override_active:
      "手動許可が有効です — デスクトップアプリと並行して同期しているため、クラウドに重複履歴が作成される可能性があります。",
    desktop_conflict_ignore_other_pc: "別のPCです（無視）",
    desktop_conflict_dismiss_heuristic: "デスクトップを終了済み（再開）",
    desktop_conflict_restore_protection: "拡張の同期を停止（推奨）",
    desktop_conflict_allow_anyway_action: "それでも拡張機能で同期を続ける…",
    desktop_conflict_confirm_title: "拡張機能で同期を続けますか？",
    desktop_conflict_confirm_body:
      "同じPCで CrossPaste デスクトップと Chrome 拡張を同時実行すると、コピーごとに2回クラウドへアップロードされ、容量・Fair Use クォータ・デバイス枠を浪費します。",
    desktop_conflict_auto_resume_hint:
      "推奨：デスクトップアプリ実行中は拡張機能を一時停止のままにしてください。デスクトップアプリを終了すると自動で再開します。",
    desktop_conflict_heuristic_resume_hint:
      "推奨：このPCでデスクトップアプリ実行中は拡張機能を一時停止のままにしてください。Native Messaging 未接続のため、終了後はバナーの「デスクトップを終了済み（再開）」を押してください（別PCの場合は無視できます）。",
    desktop_conflict_confirm_cancel: "一時停止のままにする（推奨）",
    desktop_conflict_confirm_proceed: "それでも続行（重複の可能性あり）",
    desktop_conflict_settings_section: "同一PCデスクトップ競合保護",
    desktop_conflict_settings_status_clear: "ネイティブデスクトップアプリ未検出",
    desktop_conflict_settings_status_cloud_paused:
      "デスクトップ実行中 — 重複防止のためクラウドアップロード停止中",
    desktop_conflict_settings_status_local_paused:
      "デスクトップ実行中 — 拡張の取得を一時停止中",
    desktop_conflict_settings_status_heuristic_paused:
      "重複アップロードの疑い — 拡張アップロード停止中",
    desktop_conflict_settings_status_override:
      "デスクトップ検出 — 手動許可が有効（重複リスクあり）",
    desktop_conflict_override_toggle_label:
      "拡張機能での同期を続行（重複アップロードの可能性あり）",
    desktop_conflict_override_toggle_desc:
      "既定ではオフです。同時実行で重複アップロードが発生するリスクを理解した上で有効にしてください。",
    desktop_conflict_ignored_devices_title: "無視済みの同一OSコンピューター",
    desktop_conflict_remove_ignored: "削除",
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
    open_crosspaste_title: "CrossPaste 열기",
    desktop_conflict_tooltip_cloud_risk:
      "CrossPaste: 데스크톱 앱 감지 — 중복 업로드 방지를 위해 확장 클라우드 업로드 일시 중지됨",
    desktop_conflict_tooltip_local:
      "CrossPaste: 데스크톱 앱 실행 중 — 확장 클립보드 수집 일시 중지됨",
    desktop_conflict_tooltip_heuristic:
      "CrossPaste: 이 PC에서 중복 클라우드 업로드 의심 — 확장 업로드 일시 중지됨",
    desktop_conflict_tooltip_override:
      "CrossPaste: 데스크톱 앱이 감지되었지만 확장 동기화 강제 허용이 켜져 있습니다(중복 위험)",
    desktop_conflict_notif_cloud_title: "클라우드 중복 업로드 방지됨",
    desktop_conflict_notif_cloud_body:
      "이 PC에서 CrossPaste 데스크톱 앱이 실행 중입니다. 중복 업로드와 추가 클라우드 저장소 소모를 막기 위해 확장 수집 및 업로드를 일시 중지했습니다.",
    desktop_conflict_notif_override_title:
      "데스크톱 앱 감지됨 — 중복 업로드 위험",
    desktop_conflict_notif_override_body:
      "이 PC에서 CrossPaste 데스크톱 앱과 확장 강제 동기화가 함께 실행 중입니다. 클라우드에 중복 항목이 업로드될 수 있습니다.",
    desktop_conflict_notif_local_title: "CrossPaste 데스크톱 앱 감지됨",
    desktop_conflict_notif_local_body:
      "이 PC에서 CrossPaste 데스크톱 앱이 실행 중입니다. 중복 업로드를 피하기 위해 확장을 일시 중지했으며, 데스크톱 앱을 종료하면 자동으로 재개됩니다.",
    desktop_conflict_notif_local_override_title:
      "데스크톱 앱 실행 중 — 확장 동기화 계속 진행 중",
    desktop_conflict_notif_local_override_body:
      "이 PC에서 CrossPaste 데스크톱 앱이 실행 중이지만 수동 허용이 켜져 있습니다. 확장이 클립보드를 계속 수집하며 중복 업로드가 발생할 수 있습니다.",
    desktop_conflict_notif_heuristic_title: "중복 클라우드 업로드 의심 감지",
    desktop_conflict_notif_heuristic_body:
      "몇 초 내에 같은 OS 기기 \"%s\"에서 동일한 클립보드 항목을 수신했습니다. 중복 방지를 위해 확장 업로드를 일시 중지했습니다.",
    desktop_conflict_notif_heuristic_override_title:
      "중복 클라우드 업로드 의심 — 확장 동기화 계속 진행 중",
    desktop_conflict_notif_heuristic_override_body:
      "몇 초 내에 같은 OS 기기 \"%s\"에서 동일한 클립보드 항목을 수신했습니다. 수동 허용이 켜져 있어 확장이 계속 업로드하며 중복이 발생할 수 있습니다.",
    desktop_conflict_banner_cloud_title:
      "네이티브 데스크톱 앱 감지됨 — 클라우드 중복 업로드 위험",
    desktop_conflict_banner_cloud_desc:
      "이 PC에서 CrossPaste 데스크톱 앱이 실행 중입니다. 함께 실행하면 클라우드 클립보드에 중복 업로드되어 추가 저장 공간과 기기 슬롯을 소모합니다.",
    desktop_conflict_banner_cloud_diff_account:
      "데스크톱 앱이 다른 계정으로 클라우드 동기화 중입니다. 함께 실행하면 같은 클립보드가 중복 업로드됩니다.",
    desktop_conflict_banner_local_title:
      "이 PC에서 CrossPaste 데스크톱 앱이 실행 중입니다",
    desktop_conflict_banner_local_desc:
      "같은 클립보드 중복 감시와 클라우드 중복 업로드를 막기 위해 확장의 수집과 업로드를 자동으로 일시 중지했습니다.",
    desktop_conflict_banner_local_desc_override:
      "이 PC에서 CrossPaste 데스크톱 앱이 실행 중이지만 수동 허용이 활성화되어 있습니다. 확장이 클립보드를 계속 수집하므로 데스크톱 클라우드 동기화가 켜져 있으면 중복 업로드가 발생합니다.",
    desktop_conflict_banner_heuristic_title:
      "이 PC에서 중복 클라우드 업로드가 의심됩니다",
    desktop_conflict_banner_heuristic_desc:
      "몇 초 내에 같은 OS 기기 \"%s\"에서 동일한 항목을 수신했습니다. 이 PC의 CrossPaste 데스크톱이라면 동시 실행 시 중복 업로드가 발생합니다.",
    desktop_conflict_status_paused_readonly:
      "수집 및 업로드가 일시 중지되었습니다(기록 조회·검색·복사는 가능). 데스크톱 앱을 종료하면 동기화가 자동 재개됩니다.",
    desktop_conflict_status_heuristic_paused_readonly:
      "수집 및 업로드가 일시 중지되었습니다(기록 조회·검색·복사는 가능). Native Messaging 연결이 없어 종료를 자동 감지할 수 없으므로, 데스크톱 종료 후 '데스크톱 종료됨 — 재개'를 누르거나 다른 PC라면 무시하세요.",
    desktop_conflict_status_override_active:
      "수동 허용이 활성화됨 — 데스크톱 앱과 함께 동기화 중이므로 클라우드에 중복 항목이 생성될 수 있습니다.",
    desktop_conflict_ignore_other_pc: "다른 PC입니다 (무시)",
    desktop_conflict_dismiss_heuristic: "데스크톱 종료됨 — 재개",
    desktop_conflict_restore_protection: "확장 동기화 중지 (권장)",
    desktop_conflict_allow_anyway_action: "그래도 확장에서 계속 동기화…",
    desktop_conflict_confirm_title: "확장에서 계속 동기화할까요?",
    desktop_conflict_confirm_body:
      "같은 PC에서 CrossPaste 데스크톱과 Chrome 확장을 함께 실행하면 매 복사마다 클라우드에 두 번 업로드되어 저장 공간, Fair Use 할당량, 기기 슬롯이 낭비됩니다.",
    desktop_conflict_auto_resume_hint:
      "권장: 데스크톱 앱이 실행되는 동안 확장을 일시 중지 상태로 두세요. 데스크톱 앱을 종료하면 확장이 자동으로 동기화를 재개합니다.",
    desktop_conflict_heuristic_resume_hint:
      "권장: 이 PC에서 데스크톱 앱이 실행되는 동안 확장을 일시 중지 상태로 두세요. Native Messaging이 없으므로 종료 후 배너에서 '데스크톱 종료됨 — 재개'를 클릭해야 합니다(다른 PC라면 무시할 수 있습니다).",
    desktop_conflict_confirm_cancel: "일시 중지 유지 (권장)",
    desktop_conflict_confirm_proceed: "계속 진행 (중복 발생 가능)",
    desktop_conflict_settings_section: "동일 PC 데스크톱 충돌 보호",
    desktop_conflict_settings_status_clear: "네이티브 데스크톱 앱 감지되지 않음",
    desktop_conflict_settings_status_cloud_paused:
      "데스크톱 앱 실행 중 — 중복 방지를 위해 클라우드 업로드 중지됨",
    desktop_conflict_settings_status_local_paused:
      "데스크톱 앱 실행 중 — 확장 수집 일시 중지됨",
    desktop_conflict_settings_status_heuristic_paused:
      "중복 업로드 의심 — 확장 업로드 일시 중지됨",
    desktop_conflict_settings_status_override:
      "데스크톱 앱 감지됨 — 수동 허용 활성 (중복 위험)",
    desktop_conflict_override_toggle_label:
      "확장에서 계속 동기화 (중복 업로드 발생 가능)",
    desktop_conflict_override_toggle_desc:
      "기본값은 꺼짐입니다. 동시 실행 시 중복 업로드가 발생할 수 있음을 인지한 경우에만 켜세요.",
    desktop_conflict_ignored_devices_title: "무시된 동일 OS 컴퓨터",
    desktop_conflict_remove_ignored: "제거",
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
    open_crosspaste_title: "Abrir CrossPaste",
    desktop_conflict_tooltip_cloud_risk:
      "CrossPaste: App de desktop detectado — envio na nuvem pausado para evitar duplicatas",
    desktop_conflict_tooltip_local:
      "CrossPaste: App de desktop em execução — captura da extensão pausada",
    desktop_conflict_tooltip_heuristic:
      "CrossPaste: Possível envio duplicado na nuvem neste PC — envio pausado",
    desktop_conflict_tooltip_override:
      "CrossPaste: App de desktop detectado com sincronização forçada na extensão (risco de duplicatas)",
    desktop_conflict_notif_cloud_title: "Envio duplicado na nuvem evitado",
    desktop_conflict_notif_cloud_body:
      "O app CrossPaste de desktop está em execução neste PC. A captura e o envio na nuvem da extensão foram pausados para evitar duplicatas e consumo extra de espaço.",
    desktop_conflict_notif_override_title:
      "App de desktop detectado — risco de duplicatas",
    desktop_conflict_notif_override_body:
      "O app CrossPaste de desktop está rodando enquanto a exceção manual da extensão está ativa. Executar ambos enviará itens duplicados para a nuvem.",
    desktop_conflict_notif_local_title: "App CrossPaste de desktop detectado",
    desktop_conflict_notif_local_body:
      "O app CrossPaste de desktop está rodando neste PC. A extensão foi pausada para evitar envios duplicados e será retomada automaticamente ao fechar o app.",
    desktop_conflict_notif_local_override_title:
      "App de desktop ativo — extensão continua sincronizando",
    desktop_conflict_notif_local_override_body:
      "O app CrossPaste de desktop está em execução com a exceção manual ativada. A extensão segue capturando a área de transferência e pode gerar envios duplicados.",
    desktop_conflict_notif_heuristic_title: "Possível envio duplicado na nuvem",
    desktop_conflict_notif_heuristic_body:
      "O mesmo item da área de transferência chegou de \"%s\" no mesmo SO em segundos. O envio da extensão foi pausado para evitar duplicatas.",
    desktop_conflict_notif_heuristic_override_title:
      "Possível envio duplicado — extensão continua sincronizando",
    desktop_conflict_notif_heuristic_override_body:
      "O mesmo item da área de transferência chegou de \"%s\" no mesmo SO em segundos. Como a exceção manual está ativa, a extensão continua enviando e pode criar duplicatas.",
    desktop_conflict_banner_cloud_title:
      "App de desktop detectado — risco de envios duplicados na nuvem",
    desktop_conflict_banner_cloud_desc:
      "O app nativo CrossPaste está rodando neste PC. Executar ambos enviará dados duplicados para o CrossPaste Cloud, consumindo espaço e vagas de dispositivo extras.",
    desktop_conflict_banner_cloud_diff_account:
      "O app de desktop está sincronizando na nuvem em outra conta. Executar ambos monitora a mesma área de transferência e gera envios duplicados.",
    desktop_conflict_banner_local_title:
      "O app CrossPaste de desktop está em execução neste PC",
    desktop_conflict_banner_local_desc:
      "Para evitar monitorar a área de transferência duas vezes ou enviar duplicatas ao CrossPaste Cloud, a extensão pausou a captura e o envio.",
    desktop_conflict_banner_local_desc_override:
      "O app CrossPaste de desktop está rodando neste PC enquanto a exceção manual está ativa. A extensão segue capturando a área de transferência e pode enviar duplicatas se a nuvem do desktop estiver ativa.",
    desktop_conflict_banner_heuristic_title:
      "Possível envio duplicado na nuvem neste PC",
    desktop_conflict_banner_heuristic_desc:
      "Um item idêntico foi recebido do dispositivo \"%s\" com o mesmo sistema em segundos. Se for o CrossPaste Desktop neste PC, executar ambos causa envios duplicados.",
    desktop_conflict_status_paused_readonly:
      "Captura e envio pausados (você ainda pode ver, buscar e copiar o histórico). A sincronização retorna automaticamente ao sair do app de desktop.",
    desktop_conflict_status_heuristic_paused_readonly:
      "Captura e envio pausados (você ainda pode ver, buscar e copiar o histórico). Sem Native Messaging, feche o app de desktop e clique em \"Desktop fechado — retomar\", ou ignore este dispositivo se for outro PC.",
    desktop_conflict_status_override_active:
      "Exceção manual ativa — a extensão continua sincronizando junto com o app de desktop e pode criar registros duplicados na nuvem.",
    desktop_conflict_ignore_other_pc: "É outro PC (ignorar)",
    desktop_conflict_dismiss_heuristic: "Desktop fechado — retomar",
    desktop_conflict_restore_protection: "Pausar sincronização (Recomendado)",
    desktop_conflict_allow_anyway_action:
      "Continuar sincronizando na extensão mesmo assim…",
    desktop_conflict_confirm_title: "Continuar sincronizando na extensão?",
    desktop_conflict_confirm_body:
      "Executar o CrossPaste Desktop e esta extensão do Chrome no mesmo PC enviará cada cópia duas vezes para o CrossPaste Cloud, desperdiçando espaço, cota Fair Use e vagas de dispositivo.",
    desktop_conflict_auto_resume_hint:
      "Recomendado: mantenha a extensão pausada enquanto o app nativo estiver aberto. Ela retomará automaticamente quando você sair do app de desktop.",
    desktop_conflict_heuristic_resume_hint:
      "Recomendado: mantenha a extensão pausada enquanto o app de desktop estiver aberto neste PC. Sem Native Messaging, clique em \"Desktop fechado — retomar\" no banner após fechá-lo (ou ignore o dispositivo se for outro PC).",
    desktop_conflict_confirm_cancel: "Manter pausado (Recomendado)",
    desktop_conflict_confirm_proceed: "Continuar assim mesmo (pode duplicar)",
    desktop_conflict_settings_section: "Proteção com app de desktop no mesmo PC",
    desktop_conflict_settings_status_clear: "Nenhum app de desktop nativo detectado",
    desktop_conflict_settings_status_cloud_paused:
      "App de desktop ativo — envio na nuvem pausado contra duplicatas",
    desktop_conflict_settings_status_local_paused:
      "App de desktop ativo — captura da extensão pausada",
    desktop_conflict_settings_status_heuristic_paused:
      "Suspeita de envio duplicado — envio da extensão pausado",
    desktop_conflict_settings_status_override:
      "App de desktop detectado — exceção manual ativa (risco de duplicatas)",
    desktop_conflict_override_toggle_label:
      "Continuar sincronizando na extensão (pode gerar envios duplicados)",
    desktop_conflict_override_toggle_desc:
      "Desativado por padrão. Ative apenas se estiver ciente do risco de envios duplicados.",
    desktop_conflict_ignored_devices_title: "Outros PCs ignorados (mesmo SO)",
    desktop_conflict_remove_ignored: "Remover",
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
    open_crosspaste_title: "打开 CrossPaste",
    desktop_conflict_tooltip_cloud_risk:
      "CrossPaste：检测到本机已运行原生桌面应用，已暂停扩展云端上传以避免重复上传",
    desktop_conflict_tooltip_local:
      "CrossPaste：检测到本机已运行原生桌面应用，已暂停扩展监听",
    desktop_conflict_tooltip_heuristic:
      "CrossPaste：检测到疑似本机重复上传云剪贴板，已暂停扩展上传",
    desktop_conflict_tooltip_override:
      "CrossPaste：本机桌面应用运行中，已手动允许扩展继续同步（可能产生重复上传）",
    desktop_conflict_notif_cloud_title: "已阻止云剪贴板重复上传",
    desktop_conflict_notif_cloud_body:
      "检测到本机已运行 CrossPaste 原生桌面应用。同时运行会导致重复上传云剪贴板并消耗额外云空间，已自动暂停扩展抓取与上传。",
    desktop_conflict_notif_override_title:
      "检测到本机桌面应用 — 存在重复上传风险",
    desktop_conflict_notif_override_body:
      "本机正在运行 CrossPaste 原生桌面应用，且扩展已手动开启继续同步，同时运行会导致剪贴板数据重复上传到云剪贴板。",
    desktop_conflict_notif_local_title: "检测到本机已运行 CrossPaste 桌面应用",
    desktop_conflict_notif_local_body:
      "已自动暂停扩展剪贴板抓取与上传以避免重复上传云剪贴板；退出原生桌面应用后插件将自动恢复同步。",
    desktop_conflict_notif_local_override_title:
      "检测到本机桌面应用 — 插件仍在同步",
    desktop_conflict_notif_local_override_body:
      "本机正在运行 CrossPaste 原生桌面应用，因已手动允许继续同步，扩展仍会监听剪贴板并可能产生重复上传。",
    desktop_conflict_notif_heuristic_title: "疑似本机重复上传云剪贴板",
    desktop_conflict_notif_heuristic_body:
      "短时间内收到同系统设备「%s」上传的相同剪贴板内容，已暂停扩展上传以避免重复上传。",
    desktop_conflict_notif_heuristic_override_title:
      "疑似重复上传云剪贴板 — 插件仍在同步",
    desktop_conflict_notif_heuristic_override_body:
      "短时间内收到同系统设备「%s」上传的相同剪贴板内容，因已手动允许继续同步，扩展仍在上传并可能产生重复云记录。",
    desktop_conflict_banner_cloud_title:
      "检测到本机已运行原生桌面应用 — 存在重复上传云剪贴板风险",
    desktop_conflict_banner_cloud_desc:
      "检测到本机已运行 CrossPaste 原生桌面应用，同时运行会导致剪贴板数据重复上传到云剪贴板（并占用额外云空间与设备名额）。",
    desktop_conflict_banner_cloud_diff_account:
      "检测到本机 CrossPaste 原生桌面应用正在使用不同账号开启云同步，同时运行会导致两端重复监听系统剪贴板并重复上传。",
    desktop_conflict_banner_local_title:
      "检测到本机已运行 CrossPaste 原生桌面应用",
    desktop_conflict_banner_local_desc:
      "为避免两端同时监听系统剪贴板或导致数据重复上传到云剪贴板，已自动暂停扩展抓取与上传。",
    desktop_conflict_banner_local_desc_override:
      "本机正在运行 CrossPaste 原生桌面应用，由于已手动允许继续同步，扩展仍在监听剪贴板；若桌面端开启云同步将导致重复上传。",
    desktop_conflict_banner_heuristic_title:
      "疑似本机原生应用与插件同时上传云剪贴板",
    desktop_conflict_banner_heuristic_desc:
      "短时间内收到来自同系统设备「%s」的完全相同剪贴板条目。若该设备为本机 CrossPaste 原生应用，同时运行会导致重复上传云剪贴板。",
    desktop_conflict_status_paused_readonly:
      "已自动暂停扩展抓取与云端上传（仍可只读查看、搜索和复制云剪贴板历史）。退出原生桌面应用后插件将自动恢复同步。",
    desktop_conflict_status_heuristic_paused_readonly:
      "已自动暂停扩展抓取与云端上传（仍可只读查看、搜索和复制云剪贴板历史）。当前未连接原生桌面端通道，无法自动检测退出：关闭本机桌面端后请点击「已关闭桌面端（恢复同步）」，若是另一台电脑请点击「这是另一台电脑（忽略）」。",
    desktop_conflict_status_override_active:
      "已按您的选择继续在插件同步 — 与本机桌面应用同时运行可能产生重复云记录并占用额外配额。",
    desktop_conflict_ignore_other_pc: "这是另一台电脑（忽略）",
    desktop_conflict_dismiss_heuristic: "已关闭桌面端（恢复同步）",
    desktop_conflict_restore_protection: "恢复自动防重保护（推荐）",
    desktop_conflict_allow_anyway_action: "仍继续在插件同步（可能产生重复上传）…",
    desktop_conflict_confirm_title: "确认仍继续在插件同步？",
    desktop_conflict_confirm_body:
      "在同一台电脑上同时运行 CrossPaste 原生桌面应用和 Chrome 插件时，每次复制都会被两端重复抓取并分配不同 ID 双份上传至云剪贴板，造成重复记录并浪费云空间、Fair Use 配额与设备名额。",
    desktop_conflict_auto_resume_hint:
      "建议保持暂停：退出原生桌面应用后插件将自动恢复同步，无需手动开启此项。",
    desktop_conflict_heuristic_resume_hint:
      "建议保持暂停：当前为无 Native Messaging 启发式检测，关闭本机桌面应用后请在顶部横幅点击「已关闭桌面端（恢复同步）」（若该设备是另一台电脑，请点击「这是另一台电脑（忽略）」）。",
    desktop_conflict_confirm_cancel: "保持暂停（推荐）",
    desktop_conflict_confirm_proceed: "知晓风险，仍继续同步",
    desktop_conflict_settings_section: "同机桌面端防重保护",
    desktop_conflict_settings_status_clear: "未检测到本机原生桌面应用",
    desktop_conflict_settings_status_cloud_paused:
      "本机桌面应用运行中 — 已暂停扩展云端上传防重",
    desktop_conflict_settings_status_local_paused:
      "本机桌面应用运行中 — 已暂停扩展剪贴板抓取",
    desktop_conflict_settings_status_heuristic_paused:
      "检测到疑似同机重复上传 — 已暂停扩展上传",
    desktop_conflict_settings_status_override:
      "本机桌面应用运行中 — 已手动放行同步（存在重复上传风险）",
    desktop_conflict_override_toggle_label:
      "仍继续在插件同步（可能产生重复上传）",
    desktop_conflict_override_toggle_desc:
      "默认关闭。仅在明确知晓可能造成云剪贴板重复上传时开启。",
    desktop_conflict_ignored_devices_title: "已忽略的同系统其他电脑",
    desktop_conflict_remove_ignored: "移除",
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
    open_crosspaste_title: "開啟 CrossPaste",
    desktop_conflict_tooltip_cloud_risk:
      "CrossPaste：偵測到本機已執行原生桌面應用，已暫停擴充功能雲端上傳以避免重複上傳",
    desktop_conflict_tooltip_local:
      "CrossPaste：偵測到本機已執行原生桌面應用，已暫停擴充功能監聽",
    desktop_conflict_tooltip_heuristic:
      "CrossPaste：偵測到疑似本機重複上傳雲端剪貼簿，已暫停擴充功能上傳",
    desktop_conflict_tooltip_override:
      "CrossPaste：本機桌面應用執行中，已手動允許擴充功能繼續同步（可能產生重複上傳）",
    desktop_conflict_notif_cloud_title: "已阻止雲端剪貼簿重複上傳",
    desktop_conflict_notif_cloud_body:
      "偵測到本機已執行 CrossPaste 原生桌面應用。同時執行會導致重複上傳雲端剪貼簿並消耗額外雲端空間，已自動暫停擴充功能擷取與上傳。",
    desktop_conflict_notif_override_title:
      "偵測到本機桌面應用 — 存在重複上傳風險",
    desktop_conflict_notif_override_body:
      "本機正在執行 CrossPaste 原生桌面應用，且擴充功能已手動開啟繼續同步，同時執行會導致剪貼簿資料重複上傳至雲端剪貼簿。",
    desktop_conflict_notif_local_title: "偵測到本機已執行 CrossPaste 桌面應用",
    desktop_conflict_notif_local_body:
      "已自動暫停擴充功能擷取與上傳以避免重複上傳雲端剪貼簿；結束原生桌面應用後擴充功能將自動恢復同步。",
    desktop_conflict_notif_local_override_title:
      "偵測到本機桌面應用 — 擴充功能仍在同步",
    desktop_conflict_notif_local_override_body:
      "本機正在執行 CrossPaste 原生桌面應用，因已手動允許繼續同步，擴充功能仍會監聽剪貼簿並可能產生重複上傳。",
    desktop_conflict_notif_heuristic_title: "疑似本機重複上傳雲端剪貼簿",
    desktop_conflict_notif_heuristic_body:
      "短時間內收到同系統裝置「%s」上傳的相同剪貼簿內容，已暫停擴充功能上傳以避免重複上傳。",
    desktop_conflict_notif_heuristic_override_title:
      "疑似重複上傳雲端剪貼簿 — 擴充功能仍在同步",
    desktop_conflict_notif_heuristic_override_body:
      "短時間內收到同系統裝置「%s」上傳的相同剪貼簿內容，因已手動允許繼續同步，擴充功能仍在上傳並可能產生重複雲端紀錄。",
    desktop_conflict_banner_cloud_title:
      "偵測到本機已執行原生桌面應用 — 存在重複上傳雲端剪貼簿風險",
    desktop_conflict_banner_cloud_desc:
      "偵測到本機已執行 CrossPaste 原生桌面應用，同時執行會導致剪貼簿資料重複上傳到雲端剪貼簿（並佔用額外雲端空間與裝置名額）。",
    desktop_conflict_banner_cloud_diff_account:
      "偵測到本機 CrossPaste 原生桌面應用正使用不同帳號開啟雲端同步，同時執行會導致兩端重複監聽系統剪貼簿並重複上傳。",
    desktop_conflict_banner_local_title:
      "偵測到本機已執行 CrossPaste 原生桌面應用",
    desktop_conflict_banner_local_desc:
      "為避免兩端同時監聽系統剪貼簿或導致資料重複上傳至雲端剪貼簿，已自動暫停擴充功能擷取與上傳。",
    desktop_conflict_banner_local_desc_override:
      "本機正在執行 CrossPaste 原生桌面應用，由於已手動允許繼續同步，擴充功能仍在監聽剪貼簿；若桌面端開啟雲端同步將導致重複上傳。",
    desktop_conflict_banner_heuristic_title:
      "疑似本機原生應用與擴充功能同時上傳雲端剪貼簿",
    desktop_conflict_banner_heuristic_desc:
      "短時間內收到來自同系統裝置「%s」的完全相同剪貼簿項目。若該裝置為本機 CrossPaste 原生應用，同時執行會導致重複上傳雲端剪貼簿。",
    desktop_conflict_status_paused_readonly:
      "已自動暫停擴充功能擷取與雲端上傳（仍可唯讀檢視、搜尋與複製雲端剪貼簿歷史）。結束原生桌面應用後擴充功能將自動恢復同步。",
    desktop_conflict_status_heuristic_paused_readonly:
      "已自動暫停擴充功能擷取與雲端上傳（仍可唯讀檢視、搜尋與複製雲端剪貼簿歷史）。目前未連線原生桌面端通道，無法自動偵測結束：關閉本機桌面端後請點擊「已關閉桌面端（恢復同步）」，若是另一台電腦請點擊「這是另一台電腦（忽略）」。",
    desktop_conflict_status_override_active:
      "已依您的選擇繼續在擴充功能同步 — 與本機桌面應用同時執行可能產生重複雲端紀錄並佔用額外配額。",
    desktop_conflict_ignore_other_pc: "這是另一台電腦（忽略）",
    desktop_conflict_dismiss_heuristic: "已關閉桌面端（恢復同步）",
    desktop_conflict_restore_protection: "恢復自動防重保護（建議）",
    desktop_conflict_allow_anyway_action: "仍繼續在擴充功能同步（可能產生重複上傳）…",
    desktop_conflict_confirm_title: "確認仍繼續在擴充功能同步？",
    desktop_conflict_confirm_body:
      "在同一台電腦上同時執行 CrossPaste 原生桌面應用與 Chrome 擴充功能時，每次複製都會被兩端重複擷取並分配不同 ID 雙份上傳至雲端剪貼簿，造成重複紀錄並浪費雲端空間、Fair Use 配額與裝置名額。",
    desktop_conflict_auto_resume_hint:
      "建議保持暫停：結束原生桌面應用後擴充功能將自動恢復同步，無需手動開啟此項。",
    desktop_conflict_heuristic_resume_hint:
      "建議保持暫停：目前為無 Native Messaging 啟發式偵測，關閉本機桌面應用後請在頂部橫幅點擊「已關閉桌面端（恢復同步）」（若該裝置是另一台電腦，請點擊「這是另一台電腦（忽略）」）。",
    desktop_conflict_confirm_cancel: "保持暫停（建議）",
    desktop_conflict_confirm_proceed: "知曉風險，仍繼續同步",
    desktop_conflict_settings_section: "同機桌面端防重保護",
    desktop_conflict_settings_status_clear: "未偵測到本機原生桌面應用",
    desktop_conflict_settings_status_cloud_paused:
      "本機桌面應用執行中 — 已暫停擴充功能雲端上傳防重",
    desktop_conflict_settings_status_local_paused:
      "本機桌面應用執行中 — 已暫停擴充功能剪貼簿擷取",
    desktop_conflict_settings_status_heuristic_paused:
      "偵測到疑似同機重複上傳 — 已暫停擴充功能上傳",
    desktop_conflict_settings_status_override:
      "本機桌面應用執行中 — 已手動放行同步（存在重複上傳風險）",
    desktop_conflict_override_toggle_label:
      "仍繼續在擴充功能同步（可能產生重複上傳）",
    desktop_conflict_override_toggle_desc:
      "預設關閉。僅在明確知曉可能造成雲端剪貼簿重複上傳時開啟。",
    desktop_conflict_ignored_devices_title: "已忽略的同系統其他電腦",
    desktop_conflict_remove_ignored: "移除",
  },
};
