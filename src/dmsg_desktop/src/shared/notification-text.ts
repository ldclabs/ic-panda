import type { Locale } from './locales.ts'
import type { NoticeCategory } from './notifications.ts'

const en = {
  "noticeTitle": "To do",
  "noticeTest": "Test notification",
  "noticeSecurityBody": "An account security change needs your review.",
  "noticeActionBody": "An item needs your attention.",
  "noticeMessageBody": "You have new messages.",
  "noticeServiceBody": "A service needs your attention.",
  "noticeUpdatesBody": "Open dMsg to check for new activity."
}

export type NoticeLabel = keyof typeof en
export const notificationCatalogs: Record<Locale, Record<NoticeLabel, string>> = {
  en,
  "zh": {
    "noticeTitle": "待办",
    "noticeTest": "测试通知",
    "noticeSecurityBody": "账户安全状态发生变化，请打开 dMsg 核对。",
    "noticeActionBody": "有事项需要你处理。",
    "noticeMessageBody": "你有新消息。",
    "noticeServiceBody": "有服务事项需要你查看。",
    "noticeUpdatesBody": "请打开 dMsg 核对最新动态。"
  },
  "zh-Hant": {
    "noticeTitle": "待辦",
    "noticeTest": "測試通知",
    "noticeSecurityBody": "帳戶安全狀態有變更，請開啟 dMsg 核對。",
    "noticeActionBody": "有事項需要你處理。",
    "noticeMessageBody": "你有新訊息。",
    "noticeServiceBody": "有服務事項需要你查看。",
    "noticeUpdatesBody": "請開啟 dMsg 核對最新動態。"
  },
  "ar": {
    "noticeTitle": "المطلوب إنجازه",
    "noticeTest": "اختبار الإشعارات",
    "noticeSecurityBody": "هناك تغيير في أمان الحساب يحتاج إلى مراجعتك.",
    "noticeActionBody": "هناك أمر يحتاج إلى تدخلك.",
    "noticeMessageBody": "لديك رسائل جديدة.",
    "noticeServiceBody": "هناك خدمة تحتاج إلى انتباهك.",
    "noticeUpdatesBody": "افتح dMsg للاطلاع على آخر المستجدات."
  },
  "fr": {
    "noticeTitle": "À faire",
    "noticeTest": "Tester les notifications",
    "noticeSecurityBody": "Un changement de sécurité du compte nécessite votre vérification.",
    "noticeActionBody": "Un élément nécessite votre intervention.",
    "noticeMessageBody": "Vous avez de nouveaux messages.",
    "noticeServiceBody": "Un service nécessite votre attention.",
    "noticeUpdatesBody": "Ouvrez dMsg pour consulter les dernières activités."
  },
  "de": {
    "noticeTitle": "Zu erledigen",
    "noticeTest": "Testbenachrichtigung",
    "noticeSecurityBody": "Eine Sicherheitsänderung am Konto muss geprüft werden.",
    "noticeActionBody": "Ein Vorgang benötigt deine Aufmerksamkeit.",
    "noticeMessageBody": "Du hast neue Nachrichten.",
    "noticeServiceBody": "Ein Dienst benötigt deine Aufmerksamkeit.",
    "noticeUpdatesBody": "Öffne dMsg, um neue Aktivitäten zu prüfen."
  },
  "ru": {
    "noticeTitle": "Требуют действий",
    "noticeTest": "Проверить уведомления",
    "noticeSecurityBody": "Изменение безопасности аккаунта требует проверки.",
    "noticeActionBody": "Есть вопрос, требующий вашего внимания.",
    "noticeMessageBody": "У вас новые сообщения.",
    "noticeServiceBody": "Сервис требует вашего внимания.",
    "noticeUpdatesBody": "Откройте dMsg, чтобы проверить последние события."
  },
  "es": {
    "noticeTitle": "Por hacer",
    "noticeTest": "Probar notificación",
    "noticeSecurityBody": "Un cambio de seguridad de la cuenta requiere tu revisión.",
    "noticeActionBody": "Hay un asunto que requiere tu atención.",
    "noticeMessageBody": "Tienes mensajes nuevos.",
    "noticeServiceBody": "Un servicio requiere tu atención.",
    "noticeUpdatesBody": "Abre dMsg para consultar la actividad reciente."
  },
  "pt-BR": {
    "noticeTitle": "A fazer",
    "noticeTest": "Testar notificação",
    "noticeSecurityBody": "Uma alteração na segurança da conta precisa de revisão.",
    "noticeActionBody": "Um item precisa da sua atenção.",
    "noticeMessageBody": "Você tem novas mensagens.",
    "noticeServiceBody": "Um serviço precisa da sua atenção.",
    "noticeUpdatesBody": "Abra o dMsg para conferir as atividades recentes."
  },
  "it": {
    "noticeTitle": "Da fare",
    "noticeTest": "Prova notifica",
    "noticeSecurityBody": "Una modifica alla sicurezza dell’account richiede una verifica.",
    "noticeActionBody": "Un elemento richiede il tuo intervento.",
    "noticeMessageBody": "Hai nuovi messaggi.",
    "noticeServiceBody": "Un servizio richiede la tua attenzione.",
    "noticeUpdatesBody": "Apri dMsg per controllare le attività recenti."
  },
  "ja": {
    "noticeTitle": "対応待ち",
    "noticeTest": "通知をテスト",
    "noticeSecurityBody": "アカウントのセキュリティ変更を確認してください。",
    "noticeActionBody": "対応が必要な項目があります。",
    "noticeMessageBody": "新しいメッセージがあります。",
    "noticeServiceBody": "確認が必要なサービス項目があります。",
    "noticeUpdatesBody": "dMsgを開いて最新の動きを確認してください。"
  },
  "ko": {
    "noticeTitle": "할 일",
    "noticeTest": "알림 테스트",
    "noticeSecurityBody": "계정 보안 변경 사항을 확인해 주세요.",
    "noticeActionBody": "처리가 필요한 항목이 있습니다.",
    "noticeMessageBody": "새 메시지가 있습니다.",
    "noticeServiceBody": "확인이 필요한 서비스 항목이 있습니다.",
    "noticeUpdatesBody": "dMsg를 열어 최근 활동을 확인하세요."
  },
  "id": {
    "noticeTitle": "Perlu ditangani",
    "noticeTest": "Uji notifikasi",
    "noticeSecurityBody": "Perubahan keamanan akun perlu Anda periksa.",
    "noticeActionBody": "Ada hal yang perlu Anda tangani.",
    "noticeMessageBody": "Anda memiliki pesan baru.",
    "noticeServiceBody": "Ada layanan yang memerlukan perhatian Anda.",
    "noticeUpdatesBody": "Buka dMsg untuk memeriksa aktivitas terbaru."
  },
  "tr": {
    "noticeTitle": "Yapılacaklar",
    "noticeTest": "Test bildirimi",
    "noticeSecurityBody": "Hesap güvenliğindeki bir değişikliği incelemeniz gerekiyor.",
    "noticeActionBody": "İlginizi gerektiren bir işlem var.",
    "noticeMessageBody": "Yeni mesajlarınız var.",
    "noticeServiceBody": "Bir hizmet ilginizi bekliyor.",
    "noticeUpdatesBody": "Son etkinlikleri kontrol etmek için dMsg’i açın."
  },
  "vi": {
    "noticeTitle": "Việc cần làm",
    "noticeTest": "Thử thông báo",
    "noticeSecurityBody": "Có thay đổi bảo mật tài khoản cần bạn kiểm tra.",
    "noticeActionBody": "Có việc cần bạn xử lý.",
    "noticeMessageBody": "Bạn có tin nhắn mới.",
    "noticeServiceBody": "Có dịch vụ cần bạn chú ý.",
    "noticeUpdatesBody": "Mở dMsg để kiểm tra hoạt động mới nhất."
  },
  "th": {
    "noticeTitle": "สิ่งที่ต้องทำ",
    "noticeTest": "ทดสอบการแจ้งเตือน",
    "noticeSecurityBody": "มีการเปลี่ยนแปลงความปลอดภัยของบัญชีที่คุณควรตรวจสอบ",
    "noticeActionBody": "มีรายการที่ต้องให้คุณดำเนินการ",
    "noticeMessageBody": "คุณมีข้อความใหม่",
    "noticeServiceBody": "มีบริการที่ต้องให้คุณตรวจสอบ",
    "noticeUpdatesBody": "เปิด dMsg เพื่อตรวจสอบกิจกรรมล่าสุด"
  },
  "fil": {
    "noticeTitle": "Mga gagawin",
    "noticeTest": "Subukan ang notification",
    "noticeSecurityBody": "May pagbabago sa seguridad ng account na kailangan mong suriin.",
    "noticeActionBody": "May item na kailangan mong asikasuhin.",
    "noticeMessageBody": "May mga bago kang mensahe.",
    "noticeServiceBody": "May serbisyong nangangailangan ng iyong pansin.",
    "noticeUpdatesBody": "Buksan ang dMsg para tingnan ang mga bagong aktibidad."
  },
  "ms": {
    "noticeTitle": "Perlu tindakan",
    "noticeTest": "Uji pemberitahuan",
    "noticeSecurityBody": "Perubahan keselamatan akaun memerlukan semakan anda.",
    "noticeActionBody": "Ada perkara yang perlu anda uruskan.",
    "noticeMessageBody": "Anda mempunyai mesej baharu.",
    "noticeServiceBody": "Ada perkhidmatan yang memerlukan perhatian anda.",
    "noticeUpdatesBody": "Buka dMsg untuk menyemak aktiviti terkini."
  },
  "hi": {
    "noticeTitle": "करने वाले काम",
    "noticeTest": "सूचना का परीक्षण",
    "noticeSecurityBody": "खाते की सुरक्षा में हुए बदलाव की समीक्षा करें।",
    "noticeActionBody": "एक काम पर आपको ध्यान देना है।",
    "noticeMessageBody": "आपके पास नए संदेश हैं।",
    "noticeServiceBody": "एक सेवा पर आपको ध्यान देना है।",
    "noticeUpdatesBody": "हाल की गतिविधियाँ देखने के लिए dMsg खोलें।"
  },
  "bn": {
    "noticeTitle": "করণীয়",
    "noticeTest": "বিজ্ঞপ্তি পরীক্ষা করুন",
    "noticeSecurityBody": "অ্যাকাউন্টের নিরাপত্তায় একটি পরিবর্তন পর্যালোচনা করুন।",
    "noticeActionBody": "একটি বিষয়ে আপনার পদক্ষেপ প্রয়োজন।",
    "noticeMessageBody": "আপনার নতুন বার্তা আছে।",
    "noticeServiceBody": "একটি পরিষেবায় আপনার মনোযোগ প্রয়োজন।",
    "noticeUpdatesBody": "সাম্প্রতিক কার্যকলাপ দেখতে dMsg খুলুন।"
  },
  "ur": {
    "noticeTitle": "کرنے کے کام",
    "noticeTest": "آزمائشی اطلاع",
    "noticeSecurityBody": "اکاؤنٹ کی حفاظت میں ایک تبدیلی کا جائزہ لیں۔",
    "noticeActionBody": "ایک معاملے میں آپ کی کارروائی درکار ہے۔",
    "noticeMessageBody": "آپ کے لیے نئے پیغامات ہیں۔",
    "noticeServiceBody": "ایک خدمت پر آپ کی توجہ درکار ہے۔",
    "noticeUpdatesBody": "حالیہ سرگرمی دیکھنے کے لیے dMsg کھولیں۔"
  },
  "pl": {
    "noticeTitle": "Do zrobienia",
    "noticeTest": "Test powiadomienia",
    "noticeSecurityBody": "Zmiana bezpieczeństwa konta wymaga sprawdzenia.",
    "noticeActionBody": "Jest sprawa wymagająca Twojego działania.",
    "noticeMessageBody": "Masz nowe wiadomości.",
    "noticeServiceBody": "Usługa wymaga Twojej uwagi.",
    "noticeUpdatesBody": "Otwórz dMsg, aby sprawdzić ostatnią aktywność."
  },
  "nl": {
    "noticeTitle": "Te doen",
    "noticeTest": "Testmelding",
    "noticeSecurityBody": "Een beveiligingswijziging van je account moet worden gecontroleerd.",
    "noticeActionBody": "Er is een item dat je aandacht nodig heeft.",
    "noticeMessageBody": "Je hebt nieuwe berichten.",
    "noticeServiceBody": "Een dienst heeft je aandacht nodig.",
    "noticeUpdatesBody": "Open dMsg om recente activiteit te bekijken."
  },
}

export const notificationText = (locale: Locale): Record<NoticeLabel, string> => notificationCatalogs[locale]
const bodies: Record<NoticeCategory, NoticeLabel> = { security: 'noticeSecurityBody', action: 'noticeActionBody', message: 'noticeMessageBody', service: 'noticeServiceBody' }
export const notificationBody = (locale: Locale, category: NoticeCategory, count?: number | null): string => notificationText(locale)[category !== 'security' && count === null ? 'noticeUpdatesBody' : bodies[category]]
