// Every user-facing string that has been moved behind `t()` lives here. To translate more of the
// app, add the key to `en` first: the other locales are typed `Record<MessageKey, string>`, so a
// missing translation fails the type check instead of showing a blank.
export const LOCALES = [
	['en', 'English'],
	['es', 'Español'],
	['fr', 'Français'],
	['de', 'Deutsch']
] as const;

export type Locale = (typeof LOCALES)[number][0];

const en = {
	'menu.account': 'Account',
	'menu.settings': 'Settings',
	'menu.install': 'Install app',
	'menu.shortcuts': 'Keyboard shortcuts',
	'menu.help': 'Help',
	'menu.support': 'Support',
	'menu.appearance': 'Appearance',
	'menu.signOut': 'Sign out',
	'settings.title': 'Settings',
	'settings.thisBrowser': 'Applies to this browser.',
	'settings.catalogue': 'Catalogue',
	'settings.catalogue.label': 'Show songs we don’t have yet',
	'settings.catalogue.hint':
		'Turn off to see only songs you can play right now. Songs we don’t have stay hidden, with no Request buttons.',
	'settings.catalogue.loadFailed': 'We couldn’t load this setting. Reload the page to try again.',
	'settings.catalogue.saveFailed': 'We couldn’t save this setting. Try again.',
	'settings.language': 'Language',
	'settings.language.label': 'Display language',
	'settings.language.hint': 'Menus and settings appear in this language. Songs, artists and albums keep their own names.',
	'settings.playback': 'Playback',
	'settings.autoplay.label': 'Autoplay',
	'settings.autoplay.hint': 'When your queue ends, keep playing something similar.',
	'settings.nowPlaying.label': 'Show the Now playing view',
	'settings.nowPlaying.hint': 'Open the Now playing view when a song starts.',
	'settings.explicit': 'Explicit content',
	'settings.explicit.label': 'Allow explicit content',
	'settings.explicit.hint': 'Turn off to hide songs marked explicit. Songs without a mark are not affected.',
	'settings.install': 'Install app',
	'settings.install.hint': 'Add NNTune to your home screen or desktop to open it like an app.',
	'settings.shortcuts': 'Keyboard shortcuts',
	'settings.shortcuts.hint': 'Control playback from your keyboard.',
	'install.title': 'Install NNTune',
	'install.intro': 'Open NNTune like an app, from your home screen, dock or taskbar.',
	'install.button': 'Install app',
	'install.done': 'NNTune is installed on this device.',
	'install.manual': 'Your browser does not offer a one-tap install. Add it by hand:',
	'install.ios': 'iPhone and iPad (Safari): tap Share, then Add to Home Screen.',
	'install.android': 'Android (Chrome): open the ⋮ menu, then choose Install app or Add to Home screen.',
	'install.desktop': 'Chrome and Edge on a computer: choose the install icon in the address bar, or the menu, then Install NNTune.',
	'install.mac': 'Safari on Mac: choose File, then Add to Dock.',
	'install.firefox': 'Firefox on a computer cannot install web apps. Use Chrome, Edge or Safari instead.'
} as const;

export type MessageKey = keyof typeof en;
type Messages = Record<MessageKey, string>;

const es: Messages = {
	'menu.account': 'Cuenta',
	'menu.settings': 'Ajustes',
	'menu.install': 'Instalar app',
	'menu.shortcuts': 'Atajos de teclado',
	'menu.help': 'Ayuda',
	'menu.support': 'Soporte',
	'menu.appearance': 'Apariencia',
	'menu.signOut': 'Cerrar sesión',
	'settings.title': 'Ajustes',
	'settings.thisBrowser': 'Se aplica a este navegador.',
	'settings.catalogue': 'Catálogo',
	'settings.catalogue.label': 'Mostrar canciones que aún no tenemos',
	'settings.catalogue.hint':
		'Desactívalo para ver solo las canciones que puedes reproducir ahora. Las que no tenemos quedan ocultas, sin botones de solicitud.',
	'settings.catalogue.loadFailed': 'No pudimos cargar este ajuste. Recarga la página para intentarlo de nuevo.',
	'settings.catalogue.saveFailed': 'No pudimos guardar este ajuste. Inténtalo de nuevo.',
	'settings.language': 'Idioma',
	'settings.language.label': 'Idioma de la interfaz',
	'settings.language.hint': 'Los menús y los ajustes aparecen en este idioma. Las canciones, artistas y álbumes conservan su nombre.',
	'settings.playback': 'Reproducción',
	'settings.autoplay.label': 'Reproducción automática',
	'settings.autoplay.hint': 'Cuando termine tu cola, sigue con algo similar.',
	'settings.nowPlaying.label': 'Mostrar la vista En reproducción',
	'settings.nowPlaying.hint': 'Abre la vista En reproducción cuando empieza una canción.',
	'settings.explicit': 'Contenido explícito',
	'settings.explicit.label': 'Permitir contenido explícito',
	'settings.explicit.hint': 'Desactívalo para ocultar las canciones marcadas como explícitas. Las canciones sin marca no se ven afectadas.',
	'settings.install': 'Instalar app',
	'settings.install.hint': 'Añade NNTune a tu pantalla de inicio o escritorio para abrirlo como una app.',
	'settings.shortcuts': 'Atajos de teclado',
	'settings.shortcuts.hint': 'Controla la reproducción con el teclado.',
	'install.title': 'Instalar NNTune',
	'install.intro': 'Abre NNTune como una app, desde tu pantalla de inicio, el dock o la barra de tareas.',
	'install.button': 'Instalar app',
	'install.done': 'NNTune está instalado en este dispositivo.',
	'install.manual': 'Tu navegador no ofrece instalación con un toque. Añádela a mano:',
	'install.ios': 'iPhone y iPad (Safari): toca Compartir y luego Añadir a pantalla de inicio.',
	'install.android': 'Android (Chrome): abre el menú ⋮ y elige Instalar app o Añadir a pantalla de inicio.',
	'install.desktop': 'Chrome y Edge en ordenador: elige el icono de instalar en la barra de direcciones, o el menú, y luego Instalar NNTune.',
	'install.mac': 'Safari en Mac: elige Archivo y luego Añadir al Dock.',
	'install.firefox': 'Firefox en ordenador no puede instalar apps web. Usa Chrome, Edge o Safari.'
};

const fr: Messages = {
	'menu.account': 'Compte',
	'menu.settings': 'Réglages',
	'menu.install': 'Installer l’appli',
	'menu.shortcuts': 'Raccourcis clavier',
	'menu.help': 'Aide',
	'menu.support': 'Assistance',
	'menu.appearance': 'Apparence',
	'menu.signOut': 'Se déconnecter',
	'settings.title': 'Réglages',
	'settings.thisBrowser': 'S’applique à ce navigateur.',
	'settings.catalogue': 'Catalogue',
	'settings.catalogue.label': 'Afficher les titres que nous n’avons pas encore',
	'settings.catalogue.hint':
		'Désactivez pour ne voir que les titres lisibles maintenant. Les titres que nous n’avons pas restent masqués, sans bouton Demander.',
	'settings.catalogue.loadFailed': 'Impossible de charger ce réglage. Rechargez la page pour réessayer.',
	'settings.catalogue.saveFailed': 'Impossible d’enregistrer ce réglage. Réessayez.',
	'settings.language': 'Langue',
	'settings.language.label': 'Langue d’affichage',
	'settings.language.hint': 'Les menus et les réglages s’affichent dans cette langue. Les titres, artistes et albums gardent leur nom.',
	'settings.playback': 'Lecture',
	'settings.autoplay.label': 'Lecture automatique',
	'settings.autoplay.hint': 'Quand votre file d’attente se termine, continuer avec des titres similaires.',
	'settings.nowPlaying.label': 'Afficher la vue Lecture en cours',
	'settings.nowPlaying.hint': 'Ouvrir la vue Lecture en cours quand un titre démarre.',
	'settings.explicit': 'Contenu explicite',
	'settings.explicit.label': 'Autoriser le contenu explicite',
	'settings.explicit.hint': 'Désactivez pour masquer les titres marqués explicites. Les titres sans marque ne sont pas concernés.',
	'settings.install': 'Installer l’appli',
	'settings.install.hint': 'Ajoutez NNTune à votre écran d’accueil ou à votre bureau pour l’ouvrir comme une appli.',
	'settings.shortcuts': 'Raccourcis clavier',
	'settings.shortcuts.hint': 'Contrôlez la lecture depuis votre clavier.',
	'install.title': 'Installer NNTune',
	'install.intro': 'Ouvrez NNTune comme une appli, depuis votre écran d’accueil, le Dock ou la barre des tâches.',
	'install.button': 'Installer l’appli',
	'install.done': 'NNTune est installé sur cet appareil.',
	'install.manual': 'Votre navigateur ne propose pas d’installation en un geste. Ajoutez-la à la main :',
	'install.ios': 'iPhone et iPad (Safari) : touchez Partager, puis Sur l’écran d’accueil.',
	'install.android': 'Android (Chrome) : ouvrez le menu ⋮, puis choisissez Installer l’appli ou Ajouter à l’écran d’accueil.',
	'install.desktop': 'Chrome et Edge sur ordinateur : choisissez l’icône d’installation dans la barre d’adresse, ou le menu, puis Installer NNTune.',
	'install.mac': 'Safari sur Mac : choisissez Fichier, puis Ajouter au Dock.',
	'install.firefox': 'Firefox sur ordinateur ne peut pas installer d’applis web. Utilisez Chrome, Edge ou Safari.'
};

const de: Messages = {
	'menu.account': 'Konto',
	'menu.settings': 'Einstellungen',
	'menu.install': 'App installieren',
	'menu.shortcuts': 'Tastenkürzel',
	'menu.help': 'Hilfe',
	'menu.support': 'Support',
	'menu.appearance': 'Darstellung',
	'menu.signOut': 'Abmelden',
	'settings.title': 'Einstellungen',
	'settings.thisBrowser': 'Gilt für diesen Browser.',
	'settings.catalogue': 'Katalog',
	'settings.catalogue.label': 'Songs anzeigen, die wir noch nicht haben',
	'settings.catalogue.hint':
		'Ausschalten, um nur Songs zu sehen, die du jetzt abspielen kannst. Songs, die wir nicht haben, bleiben ausgeblendet, ohne Anfrage-Schaltflächen.',
	'settings.catalogue.loadFailed': 'Diese Einstellung konnte nicht geladen werden. Lade die Seite neu und versuche es erneut.',
	'settings.catalogue.saveFailed': 'Diese Einstellung konnte nicht gespeichert werden. Versuche es erneut.',
	'settings.language': 'Sprache',
	'settings.language.label': 'Anzeigesprache',
	'settings.language.hint': 'Menüs und Einstellungen erscheinen in dieser Sprache. Songs, Künstler und Alben behalten ihre Namen.',
	'settings.playback': 'Wiedergabe',
	'settings.autoplay.label': 'Autoplay',
	'settings.autoplay.hint': 'Wenn deine Warteschlange endet, ähnliche Songs weiterspielen.',
	'settings.nowPlaying.label': 'Ansicht „Wiedergabe“ anzeigen',
	'settings.nowPlaying.hint': 'Die Ansicht „Wiedergabe“ öffnen, wenn ein Song startet.',
	'settings.explicit': 'Explizite Inhalte',
	'settings.explicit.label': 'Explizite Inhalte erlauben',
	'settings.explicit.hint': 'Ausschalten, um als explizit markierte Songs auszublenden. Songs ohne Markierung sind nicht betroffen.',
	'settings.install': 'App installieren',
	'settings.install.hint': 'Füge NNTune zu deinem Startbildschirm oder Desktop hinzu, um es wie eine App zu öffnen.',
	'settings.shortcuts': 'Tastenkürzel',
	'settings.shortcuts.hint': 'Steuere die Wiedergabe mit der Tastatur.',
	'install.title': 'NNTune installieren',
	'install.intro': 'Öffne NNTune wie eine App, vom Startbildschirm, Dock oder der Taskleiste.',
	'install.button': 'App installieren',
	'install.done': 'NNTune ist auf diesem Gerät installiert.',
	'install.manual': 'Dein Browser bietet keine Installation mit einem Tipp. Füge die App von Hand hinzu:',
	'install.ios': 'iPhone und iPad (Safari): Tippe auf Teilen und dann auf Zum Home-Bildschirm.',
	'install.android': 'Android (Chrome): Öffne das ⋮-Menü und wähle App installieren oder Zum Startbildschirm hinzufügen.',
	'install.desktop': 'Chrome und Edge am Computer: Wähle das Installationssymbol in der Adressleiste oder das Menü und dann NNTune installieren.',
	'install.mac': 'Safari am Mac: Wähle Ablage und dann Zum Dock hinzufügen.',
	'install.firefox': 'Firefox am Computer kann keine Web-Apps installieren. Nutze Chrome, Edge oder Safari.'
};

const catalogues: Record<Locale, Messages> = { en, es, fr, de };

export function translate(locale: Locale, key: MessageKey): string {
	return catalogues[locale][key];
}

export function isLocale(value: unknown): value is Locale {
	return LOCALES.some(([code]) => code === value);
}
