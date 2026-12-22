const STRINGS = {
  en: {
    stop: 'Stop',
    askTitle: 'Your assistant is asking',
    send: 'Send',
    yes: 'Yes',
    no: 'No',
    update: (version) => `Zerzura ${version} is ready. Install it now? It takes about a minute.`,
    install: 'Install',
    later: 'Later',
  },
  id: {
    stop: 'Hentikan',
    askTitle: 'Asisten bertanya',
    send: 'Kirim',
    yes: 'Ya',
    no: 'Tidak',
    update: (version) => `Zerzura versi ${version} sudah siap. Pasang sekarang? Perlu sekitar satu menit.`,
    install: 'Pasang',
    later: 'Nanti',
  },
};

export const stringsFor = (language) => STRINGS[String(language).slice(0, 2).toLowerCase()] || STRINGS.en;
