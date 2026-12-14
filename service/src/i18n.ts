// The three languages the pages speak, and how one is chosen.
//
// Language and payment are two different questions. What a visitor *reads* is
// theirs to pick, from the switcher at the top right of every page. Before
// they pick, the page follows what their browser says it prefers -- the
// language they set, not where they happen to be. A page that guesses a
// language from an IP address is wrong for every traveller, expatriate and
// VPN user at once; `Accept-Language` is the visitor's own answer.
//
// The choice is carried three ways so it survives the whole journey: as
// `?lang=` on links, as a hidden field in forms, and as a cookie for the
// return trip from a payment processor, which comes back on a URL this
// service wrote before the buyer left.

export type Lang = "en" | "tr" | "es";

export const LANGS: readonly Lang[] = ["en", "tr", "es"];
export const DEFAULT_LANG: Lang = "en";

export const isLang = (value: unknown): value is Lang =>
  typeof value === "string" && (LANGS as readonly string[]).includes(value);

/** `?lang=` wins, then the cookie, then the browser's own preference, then
 *  English. Never the IP address. */
export function pickLang(request: Request, url: URL): Lang {
  const fromQuery = url.searchParams.get("lang")?.toLowerCase();
  if (isLang(fromQuery)) return fromQuery;
  const cookie = request.headers.get("cookie") ?? "";
  const match = /(?:^|;\s*)lang=([a-z]{2})/.exec(cookie);
  if (match && isLang(match[1])) return match[1];
  return fromAcceptLanguage(request.headers.get("accept-language")) ?? DEFAULT_LANG;
}

/** The highest-weighted language in an `Accept-Language` header that the
 *  pages speak. `es-CL` counts as `es`; `q=0` means "not this one". */
export function fromAcceptLanguage(header: string | null): Lang | undefined {
  if (!header) return undefined;
  const ranked = header
    .split(",")
    .map((part, index) => {
      const [tag, ...params] = part.trim().split(";");
      const q = params.map((p) => /^\s*q=([\d.]+)\s*$/.exec(p)).find(Boolean);
      return {
        lang: (tag ?? "").trim().toLowerCase().split("-")[0],
        weight: q ? Number(q[1]) : 1,
        index,
      };
    })
    .filter((e) => Number.isFinite(e.weight) && e.weight > 0)
    .sort((a, b) => b.weight - a.weight || a.index - b.index);
  return ranked.map((e) => e.lang).find(isLang);
}

/** A relative link with the language carried along. */
export function withLang(path: string, lang: Lang): string {
  const joiner = path.includes("?") ? "&" : "?";
  return `${path}${joiner}lang=${lang}`;
}

/** The same URL, in another language — what the switcher links to. */
export function switchedTo(url: URL, lang: Lang): string {
  const next = new URL(url.toString());
  next.searchParams.set("lang", lang);
  return `${next.pathname}${next.search}`;
}

// -- the strings -------------------------------------------------------------
//
// One object per language, checked against the English one by the type below,
// so adding a string to English without its two translations is a compile
// error rather than a blank spot on the Turkish page.

const en = {
  langName: "English",
  proTitle: "bubbleTranslate Pro",

  // /buy
  checkoutUnavailable: "Checkout is not available yet.",
  providerNotConfigured: "The payment provider for your region is not configured.",
  reasonPaddleUnconfigured: "Paddle is not configured on this server yet.",
  introPaddle: (n: number, ocr: number) =>
    `The free version allows ${n} translations of selected text, ${ocr} screen boxes and ${ocr} whole screens a day. Pro removes the limit; billed through Paddle.`,
  tierFreeName: "Free",
  tierFree: (n: number, ocr: number) =>
    `${n} text translations, ${ocr} screen boxes and ${ocr} whole screens a day, one machine. The counts come back at midnight; past them, you need Pro to keep going.`,
  tierProName: "Pro",
  tierPro: "Unlimited translations, three devices. No daily limit.",
  monthly: "Monthly",
  yearly: "Yearly",
  billedMonthly: "billed monthly",
  yearlyNotePaddle: "three months free",
  emailLabel: "Your email — the licence key is sent here",
  emailPlaceholder: "you@example.com",
  continueToPayment: "Continue to payment",
  paddleNote:
    "Card details go to Paddle, not to this server. Paddle is the merchant of record and handles VAT and invoicing.",
  planUnavailable: "That plan is not available yet.",
  checkoutFailed: "Could not start checkout.",
  payWithPlx: "Pay with PLX",
  plxAmount: (plx: string) => `Send exactly ${plx} PLX from your Solana wallet.`,
  plxScan: "Scan it with a Solana wallet such as Phantom or Solflare, or open the link on this device.",
  plxOpen: "Open in wallet",
  plxWaiting: "Waiting for the payment to be confirmed on Solana. It takes under a minute — keep this page open.",
  plxNote:
    "PLX is paid straight from your own wallet on Solana; this server never sees a wallet key. A PLX payment covers one term and does not renew.",
  // The three things a buyer weighs in the second before typing a card
  // number, said once, next to the button.
  trustPlatforms: "macOS, Windows and Linux",
  trustDevices: "Three devices, one licence",
  trustCancel: "Cancel any time",
  securePayment: "Secure checkout — payment handled by Paddle",

  // /welcome
  thankYou: "Thank you",
  confirming: "Confirming your payment…",
  paymentReceived: "Payment received. Here is your licence key:",
  activating: "Activating it",
  step1: "Open bubbleTranslate.",
  step2: "Go to the <b>Account</b> section.",
  step3: "Paste the key and choose <b>Activate</b>.",
  keepKey: "It works on up to three machines. Keep this key — this page stops showing it after an hour.",
  paymentFailed: "The payment did not go through.",
  nothingCharged: "Nothing was charged.",
  tryAgain: "try again",
  youCan: "You can",
  takingLong: "This is taking longer than expected.",
  ifCharged: "If you were charged, email",
  withReference: "with reference",
  keyWillBeSent: "and the key will be sent to you.",

  // /account
  yourSubscription: "Your subscription",
  enterKeyToSee: "Enter the key you were sent to see its status.",
  keyLabel: "Your licence key",
  lookUp: "Look it up",
  lostKey: (support: string) => `Lost the key? Email ${support} from the address you bought with.`,
  cancelSubscription: "Cancel subscription",
  keepProUntil: (date: string) => `You keep Pro until ${date}.`,
  cancelWhy: "Before you go — why are you cancelling? (optional)",
  cancelReasons: {
    price: "It costs too much",
    rarely: "I don't use it often enough",
    "free-enough": "The free translations are enough for me",
    quality: "The translations aren't good enough",
    broken: "Something didn't work",
    "other-tool": "I'm using something else",
    other: "Another reason",
  } as Record<string, string>,
  cancelNote: "Anything else? (optional)",
  endOfPaidPeriod: "the end of the paid period",
  fixedTerm: (date: string, buyUrl: string) =>
    `This is a fixed-term licence — there is no recurring charge to cancel. It simply ends on ${date}, and you can <a href="${buyUrl}">buy another term</a> whenever you like.`,
  itsExpiryDate: "its expiry date",
  statusLabel: "Status",
  ends: "Ends",
  devices: (used: number, limit: number) => `Devices: ${used} of ${limit} in use`,
  paidThrough: "Paid through",
  questions: "Questions",
  status: { active: "active", expired: "expired", cancelled: "cancelled", refunded: "refunded" } as Record<string, string>,
  cycle: { monthly: "monthly", yearly: "yearly" } as Record<string, string>,

  // messages the handlers put on the pages
  enterYourKey: "Enter your licence key.",
  keyNotRecognised: "That licence key was not recognised.",
  noRecurringCharge: "This licence has no recurring charge to cancel.",
  cancelled: (date: string) => `Cancelled. Pro keeps working until ${date}.`,
  cancelNotConfigured: "Subscription management is not configured on this server.",
  manageBilling: "Manage billing",
  manageBillingNote:
    "Opens Paddle, where you can update your card, download invoices and change your plan.",
  portalNotAvailable: "Billing management is not available for this licence yet.",
  paddleRefusedPortal: "Paddle could not open the billing portal. Please contact support.",
  scheduledToCancel: (date: string) => `Scheduled to cancel on ${date}. Pro works until then.`,
  paddleRefusedCancel: "Paddle could not cancel this subscription. Please contact support.",
  paddleUnreachable: "Could not reach Paddle. Please try again shortly.",

  // the footer every page carries, linking the policies Paddle's review looks for
  'legalTerms': "Terms",
  'legalPrivacy': "Privacy",
  'legalRefunds': "Refunds",
  'legalHome': "bubbletranslate.app",
};

export type Strings = typeof en;

const tr: Strings = {
  langName: "Türkçe",
  proTitle: "bubbleTranslate Pro",

  checkoutUnavailable: "Ödeme henüz kullanılamıyor.",
  providerNotConfigured: "Bölgeniz için ödeme sağlayıcısı ayarlanmamış.",
  reasonPaddleUnconfigured: "Paddle bu sunucuda henüz ayarlanmadı.",
  introPaddle: (n: number, ocr: number) =>
    `Ücretsiz sürümde günde ${n} metin çevirisi, ${ocr} ekran kutusu ve ${ocr} tüm ekran çevirisi var. Pro sınırı kaldırır; ödeme Paddle üzerinden alınır.`,
  tierFreeName: "Ücretsiz",
  tierFree: (n: number, ocr: number) =>
    `Günde ${n} metin çevirisi, ${ocr} ekran kutusu ve ${ocr} tüm ekran, tek cihaz. Sayaçlar her gece yarısı sıfırlanır; sonrasında devam etmek için Pro gerekir.`,
  tierProName: "Pro",
  tierPro: "Sınırsız çeviri, üç cihaz. Günlük limit yok.",
  monthly: "Aylık",
  yearly: "Yıllık",
  billedMonthly: "aylık",
  yearlyNotePaddle: "üç ay bedava",
  emailLabel: "E-posta adresiniz — lisans anahtarı buraya gönderilir",
  emailPlaceholder: "siz@ornek.com",
  continueToPayment: "Ödemeye geç",
  paddleNote:
    "Kart bilgileriniz Paddle'a gider, bu sunucuya değil. Satıcı Paddle'dır; KDV ve faturayı o düzenler.",
  planUnavailable: "Bu plan henüz kullanılamıyor.",
  payWithPlx: "PLX ile öde",
  plxAmount: (plx: string) => `Solana cüzdanınızdan tam olarak ${plx} PLX gönderin.`,
  plxScan: "Phantom veya Solflare gibi bir Solana cüzdanıyla tarayın ya da bağlantıyı bu cihazda açın.",
  plxOpen: "Cüzdanda aç",
  plxWaiting: "Ödemenin Solana'da onaylanması bekleniyor. Bir dakikadan kısa sürer — bu sayfayı açık tutun.",
  plxNote:
    "PLX doğrudan Solana'daki kendi cüzdanınızdan ödenir; bu sunucu hiçbir cüzdan anahtarını görmez. Bir PLX ödemesi tek bir dönemi kapsar ve yenilenmez.",
  checkoutFailed: "Ödeme başlatılamadı.",
  trustPlatforms: "macOS, Windows ve Linux",
  trustDevices: "Tek lisans, üç cihaz",
  trustCancel: "İstediğiniz zaman iptal",
  securePayment: "Güvenli ödeme — tahsilat Paddle üzerinden yapılır",

  thankYou: "Teşekkürler",
  confirming: "Ödemeniz doğrulanıyor…",
  paymentReceived: "Ödeme alındı. Lisans anahtarınız:",
  activating: "Etkinleştirme",
  step1: "bubbleTranslate'i açın.",
  step2: "<b>Account</b> bölümüne gidin.",
  step3: "Anahtarı yapıştırıp <b>Activate</b>'e basın.",
  keepKey: "En fazla üç cihazda çalışır. Anahtarı saklayın — bu sayfa bir saat sonra onu göstermeyi bırakır.",
  paymentFailed: "Ödeme gerçekleşmedi.",
  nothingCharged: "Hiçbir ücret alınmadı.",
  tryAgain: "tekrar deneyebilirsiniz",
  youCan: "İsterseniz",
  takingLong: "Bu beklenenden uzun sürüyor.",
  ifCharged: "Ücret alındıysa",
  withReference: "referansıyla",
  keyWillBeSent: "adresine yazın; anahtar size gönderilir.",

  yourSubscription: "Aboneliğiniz",
  enterKeyToSee: "Durumunu görmek için size gönderilen anahtarı girin.",
  keyLabel: "Lisans anahtarınız",
  lookUp: "Sorgula",
  lostKey: (support: string) => `Anahtarı mı kaybettiniz? Satın aldığınız adresten ${support} adresine yazın.`,
  cancelSubscription: "Aboneliği iptal et",
  keepProUntil: (date: string) => `Pro ${date} tarihine kadar sizde kalır.`,
  cancelWhy: "Gitmeden önce: neden iptal ediyorsunuz? (isteğe bağlı)",
  cancelReasons: {
    price: "Fiyatı yüksek",
    rarely: "Yeterince sık kullanmıyorum",
    "free-enough": "Ücretsiz çeviriler bana yetiyor",
    quality: "Çeviriler yeterince iyi değil",
    broken: "Bir şey çalışmadı",
    "other-tool": "Başka bir şey kullanıyorum",
    other: "Başka bir neden",
  },
  cancelNote: "Eklemek istediğiniz bir şey var mı? (isteğe bağlı)",
  endOfPaidPeriod: "ödenen dönemin sonu",
  fixedTerm: (date: string, buyUrl: string) =>
    `Bu sabit süreli bir lisans — iptal edilecek yinelenen bir ücret yok. ${date} tarihinde kendiliğinden biter; dilediğiniz zaman <a href="${buyUrl}">yeni bir dönem satın alabilirsiniz</a>.`,
  itsExpiryDate: "bitiş tarihi",
  statusLabel: "Durum",
  ends: "Bitiş",
  devices: (used: number, limit: number) => `Cihazlar: ${limit} cihazdan ${used} tanesi kullanımda`,
  paidThrough: "Ödeme yolu:",
  questions: "Sorularınız için",
  status: { active: "etkin", expired: "süresi dolmuş", cancelled: "iptal edilmiş", refunded: "iade edilmiş" },
  cycle: { monthly: "aylık", yearly: "yıllık" },

  enterYourKey: "Lisans anahtarınızı girin.",
  keyNotRecognised: "Bu lisans anahtarı tanınmadı.",
  noRecurringCharge: "Bu lisansın iptal edilecek yinelenen bir ücreti yok.",
  cancelled: (date: string) => `İptal edildi. Pro ${date} tarihine kadar çalışmaya devam eder.`,
  cancelNotConfigured: "Abonelik yönetimi bu sunucuda ayarlanmamış.",
  manageBilling: "Faturalandırmayı yönet",
  manageBillingNote:
    "Kartınızı güncelleyebileceğiniz, faturalarınızı indirebileceğiniz ve planınızı değiştirebileceğiniz Paddle sayfasını açar.",
  portalNotAvailable: "Bu lisans için faturalandırma yönetimi henüz kullanılamıyor.",
  paddleRefusedPortal: "Paddle faturalandırma portalını açamadı. Lütfen destek ile iletişime geçin.",
  scheduledToCancel: (date: string) => `${date} tarihinde iptal edilecek. Pro o tarihe kadar çalışır.`,
  paddleRefusedCancel: "Paddle bu aboneliği iptal edemedi. Lütfen destekle iletişime geçin.",
  paddleUnreachable: "Paddle'a ulaşılamadı. Lütfen kısa süre sonra tekrar deneyin.",


  'legalTerms': "Şartlar",
  'legalPrivacy': "Gizlilik",
  'legalRefunds': "İade",
  'legalHome': "bubbletranslate.app",
};

const es: Strings = {
  langName: "Español",
  proTitle: "bubbleTranslate Pro",

  checkoutUnavailable: "El pago aún no está disponible.",
  providerNotConfigured: "El proveedor de pagos de tu región no está configurado.",
  reasonPaddleUnconfigured: "Paddle aún no está configurado en este servidor.",
  introPaddle: (n: number, ocr: number) =>
    `La versión gratuita incluye ${n} traducciones de texto, ${ocr} recuadros y ${ocr} pantallas completas al día. Pro elimina el límite; se cobra a través de Paddle.`,
  tierFreeName: "Gratis",
  tierFree: (n: number, ocr: number) =>
    `${n} traducciones de texto, ${ocr} recuadros y ${ocr} pantallas completas al día, un equipo. Los contadores se reinician a medianoche; a partir de ahí necesitas Pro para seguir.`,
  tierProName: "Pro",
  tierPro: "Traducciones ilimitadas, tres dispositivos. Sin límite diario.",
  monthly: "Mensual",
  yearly: "Anual",
  billedMonthly: "cobro mensual",
  yearlyNotePaddle: "tres meses gratis",
  emailLabel: "Tu correo — la clave de licencia se envía aquí",
  emailPlaceholder: "tu@ejemplo.com",
  continueToPayment: "Continuar al pago",
  paddleNote:
    "Los datos de la tarjeta van a Paddle, no a este servidor. Paddle es el vendedor registrado y se encarga del IVA y la facturación.",
  planUnavailable: "Ese plan aún no está disponible.",
  payWithPlx: "Pagar con PLX",
  plxAmount: (plx: string) => `Envía exactamente ${plx} PLX desde tu monedero de Solana.`,
  plxScan: "Escanéalo con un monedero de Solana como Phantom o Solflare, o abre el enlace en este dispositivo.",
  plxOpen: "Abrir en el monedero",
  plxWaiting: "Esperando a que el pago se confirme en Solana. Tarda menos de un minuto; mantén esta página abierta.",
  plxNote:
    "PLX se paga directamente desde tu propio monedero en Solana; este servidor nunca ve ninguna clave del monedero. Un pago con PLX cubre un periodo y no se renueva.",
  checkoutFailed: "No se pudo iniciar el pago.",
  trustPlatforms: "macOS, Windows y Linux",
  trustDevices: "Tres dispositivos, una licencia",
  trustCancel: "Cancela cuando quieras",
  securePayment: "Pago seguro — gestionado por Paddle",

  thankYou: "Gracias",
  confirming: "Confirmando tu pago…",
  paymentReceived: "Pago recibido. Esta es tu clave de licencia:",
  activating: "Cómo activarla",
  step1: "Abre bubbleTranslate.",
  step2: "Ve a la sección <b>Account</b>.",
  step3: "Pega la clave y elige <b>Activate</b>.",
  keepKey: "Funciona en hasta tres equipos. Guarda esta clave: esta página deja de mostrarla al cabo de una hora.",
  paymentFailed: "El pago no se completó.",
  nothingCharged: "No se ha cobrado nada.",
  tryAgain: "intentarlo de nuevo",
  youCan: "Puedes",
  takingLong: "Esto está tardando más de lo esperado.",
  ifCharged: "Si se te cobró, escribe a",
  withReference: "con la referencia",
  keyWillBeSent: "y te enviaremos la clave.",

  yourSubscription: "Tu suscripción",
  enterKeyToSee: "Introduce la clave que recibiste para ver su estado.",
  keyLabel: "Tu clave de licencia",
  lookUp: "Consultar",
  lostKey: (support: string) => `¿Perdiste la clave? Escribe a ${support} desde la dirección con la que compraste.`,
  cancelSubscription: "Cancelar suscripción",
  keepProUntil: (date: string) => `Conservas Pro hasta el ${date}.`,
  cancelWhy: "Antes de irte: ¿por qué cancelas? (opcional)",
  cancelReasons: {
    price: "Cuesta demasiado",
    rarely: "No lo uso lo suficiente",
    "free-enough": "Las traducciones gratis me bastan",
    quality: "Las traducciones no son lo bastante buenas",
    broken: "Algo no funcionó",
    "other-tool": "Uso otra herramienta",
    other: "Otro motivo",
  },
  cancelNote: "¿Algo más? (opcional)",
  endOfPaidPeriod: "final del periodo pagado",
  fixedTerm: (date: string, buyUrl: string) =>
    `Esta es una licencia de plazo fijo: no hay ningún cobro recurrente que cancelar. Simplemente termina el ${date}, y puedes <a href="${buyUrl}">comprar otro periodo</a> cuando quieras.`,
  itsExpiryDate: "su fecha de vencimiento",
  statusLabel: "Estado",
  ends: "Termina el",
  devices: (used: number, limit: number) => `Dispositivos: ${used} de ${limit} en uso`,
  paidThrough: "Pagado a través de",
  questions: "Preguntas",
  status: { active: "activa", expired: "vencida", cancelled: "cancelada", refunded: "reembolsada" },
  cycle: { monthly: "mensual", yearly: "anual" },

  enterYourKey: "Introduce tu clave de licencia.",
  keyNotRecognised: "No se reconoce esa clave de licencia.",
  noRecurringCharge: "Esta licencia no tiene ningún cobro recurrente que cancelar.",
  cancelled: (date: string) => `Cancelada. Pro sigue funcionando hasta el ${date}.`,
  cancelNotConfigured: "La gestión de suscripciones no está configurada en este servidor.",
  manageBilling: "Gestionar la facturación",
  manageBillingNote:
    "Abre Paddle, donde puedes actualizar tu tarjeta, descargar facturas y cambiar de plan.",
  portalNotAvailable: "La gestión de facturación aún no está disponible para esta licencia.",
  paddleRefusedPortal: "Paddle no pudo abrir el portal de facturación. Contacta con soporte.",
  scheduledToCancel: (date: string) => `Se cancelará el ${date}. Pro funciona hasta esa fecha.`,
  paddleRefusedCancel: "Paddle no pudo cancelar esta suscripción. Contacta con soporte.",
  paddleUnreachable: "No se pudo contactar con Paddle. Inténtalo de nuevo en unos minutos.",


  'legalTerms': "Términos",
  'legalPrivacy': "Privacidad",
  'legalRefunds': "Reembolsos",
  'legalHome': "bubbletranslate.app",
};

const STRINGS: Record<Lang, Strings> = { en, tr, es };

export const t = (lang: Lang): Strings => STRINGS[lang];
