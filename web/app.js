(() => {
  const params = new URLSearchParams(window.location.search);
  const TOKEN = params.get('token') || '';

  const state = {
    games: [],
    filteredGames: [],
    filter: 'installed',
    search: '',
    focusedGameId: null,
    selectedGame: null,
    backdropActive: 'a',
    backdropUrl: '',
    backdropSeq: 0,
    system: null,
    hw: null,
    currentOptRun: null,
    currentOptConfigs: [],
    activeQJobId: null,
    benchPollTimer: null,
    qPollTimer: null,
  };

  async function api(path, opts = {}) {
    const headers = Object.assign(
      { 'X-Hermes-Token': TOKEN },
      opts.body ? { 'Content-Type': 'application/json' } : {},
      opts.headers || {}
    );
    const res = await fetch(path, { ...opts, headers });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      throw new Error(data.error || `HTTP ${res.status}`);
    }
    return data;
  }

  function toast(msg) {
    const el = document.getElementById('toast');
    if (!el) return;
    el.textContent = msg;
    el.classList.add('show');
    clearTimeout(el._t);
    el._t = setTimeout(() => el.classList.remove('show'), 3600);
  }

  function esc(str) {
    return String(str ?? '')
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;');
  }

  // ---------------- NAVIGATION ----------------
  document.querySelectorAll('.nav-btn').forEach(btn => {
    btn.addEventListener('click', () => {
      const target = btn.dataset.view;
      document.querySelectorAll('.nav-btn').forEach(b => b.classList.remove('active'));
      btn.classList.add('active');
      document.querySelectorAll('.view-section').forEach(s => s.classList.remove('active'));
      const sec = document.getElementById(`view-${target}`);
      if (sec) sec.classList.add('active');
      if (target === 'optimizer') loadOptimizerHistory();
      if (target === 'quarantine') loadQuarantineHistory();
      if (target === 'accounts') {
        loadEpicAccounts();
        loadSystemStatus();
      }
    });
  });

  // ---------------- LIVE HARDWARE TELEMETRY (VALKYRIE HUD PILL) ----------------
  async function pollHardware() {
    try {
      const hw = await api('/api/hardware');
      state.hw = hw;
      const gpuShort = (hw.gpu_name || 'GPU')
        .replace('NVIDIA GeForce ', '')
        .replace('AMD Radeon ', '')
        .replace('Intel(R) ', '')
        .trim();
      const tempTxt = hw.gpu_temp_c != null ? `${hw.gpu_temp_c}°C` : '--°C';
      const hzTxt = `${hw.display_hz || 60}Hz`;

      let freeTxt = '';
      let diskTooltip = '';
      if (Array.isArray(hw.disks_free) && hw.disks_free.length) {
        const totalFree = Math.round(
          hw.disks_free.reduce((acc, d) => acc + Number(d.free_gb || 0), 0)
        );
        freeTxt = ` · ${totalFree} GB libres`;
        diskTooltip = hw.disks_free
          .map(d => `${d.label}: ${Math.round(d.free_gb)} GB libres`)
          .join(' | ');
      }

      const pillText = document.getElementById('hud-telemetry-text');
      if (pillText) {
        pillText.textContent = `${gpuShort} · ${tempTxt} · ${hzTxt}${freeTxt}`;
      }

      const pill = document.getElementById('hud-telemetry');
      if (pill) {
        const vramStr =
          hw.vram_used_mib != null && hw.vram_total_mib
            ? `VRAM: ${hw.vram_used_mib}/${hw.vram_total_mib} MiB`
            : 'VRAM: --';
        const cpuStr = `CPU: ${Number(hw.cpu_usage_pct || 0).toFixed(1)}%`;
        const ramStr = `RAM: ${Number(hw.ram_used_gb || 0).toFixed(1)}/${Number(hw.ram_total_gb || 0).toFixed(1)} GB`;
        const gpuUtilStr = hw.gpu_util_pct != null ? `GPU: ${hw.gpu_util_pct}%` : 'GPU: --%';
        pill.title = `${hw.gpu_name} (${gpuUtilStr}, ${vramStr})\n${cpuStr} · ${ramStr} · ${hw.display_mode} ${hzTxt}${diskTooltip ? '\n' + diskTooltip : ''}`;
        pill.style.borderColor = hw.vram_warning
          ? 'rgba(244, 63, 94, 0.72)'
          : 'rgba(255, 255, 255, 0.11)';
      }

      const optBadge = document.getElementById('opt-hw-badge');
      if (optBadge) {
        optBadge.textContent = `${hw.gpu_name} · ${hw.vram_total_mib || 4096} MiB VRAM · ${hzTxt}`;
      }
    } catch (_) {}
  }

  // ---------------- SYSTEM STATUS & DUAL-BOOT ----------------
  async function loadSystemStatus() {
    try {
      const sys = await api('/api/system');
      state.system = sys;
      const osSwitchBtn = document.getElementById('btn-os-switch');
      const gtaBtn = document.getElementById('btn-gta-console');
      const nrBtn = document.getElementById('btn-nr-console');

      if (sys.is_windows) {
        if (osSwitchBtn) osSwitchBtn.style.display = sys.shared_bridge_dir ? 'inline-flex' : 'none';
        if (gtaBtn) gtaBtn.style.display = 'none';
        if (nrBtn) nrBtn.style.display = 'none';
        const osLbl = document.getElementById('os-switch-label');
        if (osLbl) osLbl.textContent = 'Volver a Linux';
        // Hide Linux-only controls on Windows to keep Valkyrie HUD crisp
        ['wrap-hero-mangohud', 'wrap-hero-gamemode', 'btn-sync-compat'].forEach(id => {
          const el = document.getElementById(id);
          if (el) el.style.display = 'none';
        });
        document.querySelectorAll('#filter-pills .pill[data-filter="linux"], #filter-pills .pill[data-filter="winonly"]').forEach(el => {
          el.style.display = 'none';
        });
      } else {
        if (osSwitchBtn) osSwitchBtn.style.display = 'none';
        const showConsole = !!(sys.has_windows_efi && sys.has_console_scripts);
        if (gtaBtn) gtaBtn.style.display = showConsole ? 'inline-flex' : 'none';
        if (nrBtn) nrBtn.style.display = showConsole ? 'inline-flex' : 'none';
      }

      const qBadge = document.getElementById('q-engine-badge');
      if (qBadge) {
        qBadge.textContent = sys.is_windows
          ? 'Windows Defender + Auditoría PE/IOC'
          : (sys.has_clamav ? 'ClamAV + Bubblewrap + PE/IOC' : 'Bubblewrap + Auditoría PE/IOC');
      }

      const ubiTxt = document.getElementById('ubi-status-txt');
      if (ubiTxt) {
        ubiTxt.textContent = sys.is_windows
          ? (sys.ubisoft_configured ? 'Detectado en Windows' : 'No detectado aún (instálalo desde ubisoftconnect.com)')
          : (sys.ubisoft_configured ? 'Prefijo GE-Proton activo' : 'Se instalará en prefijo GE-Proton aislado');
      }
      const ubiGuide = document.getElementById('ubi-guide-txt');
      if (ubiGuide) {
        ubiGuide.textContent = sys.is_windows
          ? 'Si ya tienes Ubisoft Connect en cualquier disco, abre Ubisoft desde abajo e inicia sesión. Si no lo tienes, descárgalo desde ubisoftconnect.com y Hermes lo detectará solo.'
          : 'Pulsa Abrir Ubisoft Connect abajo: Hermes lo instalará automáticamente en un prefijo aislado con Proton para que inicies sesión.';
      }

      const heroicBtn = document.getElementById('btn-epic-import-heroic');
      if (heroicBtn) {
        heroicBtn.style.display = sys.heroic_importable ? 'inline-flex' : 'none';
      }

      // Handoff banner
      const banner = document.getElementById('handoff-banner');
      if (banner) {
        if (sys.pending_handoff && sys.pending_handoff.game_title) {
          banner.classList.add('visible');
          document.getElementById('handoff-title').textContent = `Cola de arranque: ${sys.pending_handoff.game_title}`;
          document.getElementById('handoff-sub').textContent = `Enviado desde el otro sistema operativo (${sys.pending_handoff.platform || 'local'})`;
        } else {
          banner.classList.remove('visible');
        }
      }

      // Diagnostics list
      const rows = [
        ['Sistema Operativo', sys.os, true],
        ['Carpeta de Datos (Disco con más espacio)', sys.data_dir, true],
        ['Puente Compartido Dual-Boot', sys.shared_bridge_dir || 'No montado', !!sys.shared_bridge_dir],
        ['Legendary (Epic Multi-Cuenta)', sys.has_legendary ? 'Disponible' : 'Faltante', sys.has_legendary],
        ['MangoHud (Overlay & CSV Linux)', sys.has_mangohud ? 'Instalado' : (sys.is_windows ? 'N/A en Windows' : 'No instalado'), sys.has_mangohud || sys.is_windows],
        ['PresentMon (Frames reales Windows)', sys.has_presentmon ? 'Integrado' : (!sys.is_windows ? 'N/A en Linux' : 'No hallado'), sys.has_presentmon || !sys.is_windows],
        ['GameMode', sys.has_gamemode ? 'Instalado' : (sys.is_windows ? 'Modo Juego Win11' : 'No instalado'), true],
        ['Motor Antivirus', sys.is_windows ? 'Windows Defender CLI' : (sys.has_clamav ? 'ClamAV instalado' : 'Solo PE/IOC'), sys.is_windows || sys.has_clamav],
        ['Bubblewrap (Doble Sandbox)', sys.is_windows ? 'Firewall + Carpeta aislada' : (sys.has_bwrap ? 'Activo' : 'Faltante'), sys.is_windows || sys.has_bwrap],
      ];
      const diagGrid = document.getElementById('system-diag-grid');
      if (diagGrid) {
        diagGrid.innerHTML = rows.map(([k, v, ok]) => `
          <div style="display:flex; justify-content:space-between; padding:7px 11px; background:var(--surface); border:1px solid var(--border); border-radius:9px; gap:10px;">
            <span style="color:var(--muted);">${esc(k)}</span>
            <span class="mono" style="color:${ok ? '#86efac' : '#fcd34d'}; text-align:right; word-break:break-all;">${esc(v)}</span>
          </div>
        `).join('');
      }
    } catch (e) {
      toast(`Error cargando sistema: ${e.message}`);
    }
  }

  // ---------------- DYNAMIC FULL-BLEED BACKDROP CROSSFADE ----------------
  function applyBackdropImage(url, fallbackUrl) {
    const targetUrl = url || fallbackUrl || '';
    if (targetUrl === state.backdropUrl && targetUrl !== '') return;

    const seq = ++state.backdropSeq;
    const layerA = document.getElementById('backdrop-a');
    const layerB = document.getElementById('backdrop-b');
    if (!layerA || !layerB) return;

    if (!targetUrl) {
      state.backdropUrl = '';
      layerA.classList.remove('visible');
      layerB.classList.remove('visible');
      return;
    }

    const img = new Image();
    img.onload = () => {
      if (seq !== state.backdropSeq) return;
      state.backdropUrl = targetUrl;
      const incoming = state.backdropActive === 'a' ? layerB : layerA;
      const outgoing = state.backdropActive === 'a' ? layerA : layerB;
      incoming.style.backgroundImage = `url("${targetUrl.replace(/"/g, '\\"')}")`;
      incoming.classList.add('visible');
      outgoing.classList.remove('visible');
      state.backdropActive = state.backdropActive === 'a' ? 'b' : 'a';
    };
    img.onerror = () => {
      if (seq !== state.backdropSeq) return;
      if (fallbackUrl && fallbackUrl !== targetUrl) {
        applyBackdropImage(fallbackUrl, '');
      }
    };
    img.src = targetUrl;
  }

  // ---------------- HERO FOCUS & VALKYRIE CAROUSEL ----------------
  function focusGame(g, scrollCard = true) {
    if (!g) {
      state.focusedGameId = null;
      state.selectedGame = null;
      document.getElementById('hero-title').textContent = 'Sin resultados';
      document.getElementById('hero-tier').textContent = 'BIBLIOTECA';
      document.getElementById('hero-tier').className = 'tier-chip tier-unknown';
      document.getElementById('hero-playtime').textContent = '--';
      document.getElementById('hero-platform-text').textContent = 'Ajusta tu filtro o búsqueda';
      document.getElementById('hero-play-label').textContent = 'Jugar';
      applyBackdropImage('', '');
      return;
    }

    state.focusedGameId = g.id;
    state.selectedGame = g;

    document.getElementById('hero-title').textContent = g.title;

    const tierEl = document.getElementById('hero-tier');
    const tier = (g.protondb_tier || 'unknown').toLowerCase();
    if (!g.linux_playable) {
      tierEl.className = 'tier-chip tier-winonly';
      tierEl.textContent = 'SOLO WINDOWS';
    } else {
      tierEl.className = `tier-chip tier-${tier}`;
      tierEl.textContent = tier === 'unknown' ? 'VERIFICADO' : tier.toUpperCase();
    }

    const hrs =
      g.playtime_mins >= 60
        ? `${(g.playtime_mins / 60).toFixed(1)} h`
        : g.playtime_mins > 0
          ? `${g.playtime_mins} min`
          : 'Sin registrar';
    document.getElementById('hero-playtime').textContent = hrs;

    const platName =
      g.platform === 'epic' && g.account_label
        ? `Epic (${g.account_label})`
        : g.platform === 'sandbox'
          ? 'Doble Sandbox'
          : g.platform.charAt(0).toUpperCase() + g.platform.slice(1);
    const acPart = g.anticheat_name ? ` · AC: ${g.anticheat_name}` : '';
    document.getElementById('hero-platform-text').textContent =
      `${platName} · ${g.installed ? 'Instalado' : 'En biblioteca'}${acPart}`;

    document.getElementById('hero-play-label').textContent = g.installed ? 'Jugar' : 'Instalar';
    document.getElementById('hero-mangohud').checked = !!g.mangohud;
    document.getElementById('hero-gamemode').checked = !!g.gamemode;

    applyBackdropImage(g.hero_url || g.cover_url || '', g.cover_url || '');

    // Highlight active card in carousel
    const track = document.getElementById('games-carousel');
    if (track) {
      track.querySelectorAll('.poster-item').forEach(el => {
        const isAct = el.dataset.id === g.id;
        el.classList.toggle('active', isAct);
        if (isAct && scrollCard) {
          el.scrollIntoView({ behavior: 'smooth', inline: 'center', block: 'nearest' });
        }
      });
    }
  }

  function renderQuickLaunch() {
    const strip = document.getElementById('quick-launch-strip');
    const container = document.getElementById('quick-launch-items');
    if (!strip || !container) return;

    const installed = state.games.filter(g => g.installed);
    if (!installed.length) {
      strip.classList.remove('visible');
      return;
    }

    const top = [...installed]
      .sort((a, b) => (b.playtime_mins || 0) - (a.playtime_mins || 0) || a.title.localeCompare(b.title))
      .slice(0, 4);

    container.innerHTML = top.map(g => {
      const hrs = g.playtime_mins >= 60
        ? `${(g.playtime_mins / 60).toFixed(0)}h`
        : (g.playtime_mins > 0 ? `${g.playtime_mins}m` : '');
      const thumb = g.cover_url
        ? `<img class="quick-pill-thumb" src="${esc(g.cover_url)}" alt="" onerror="this.style.display='none'" />`
        : '';
      return `
        <button class="quick-pill" data-id="${esc(g.id)}" title="Abrir rápido ${esc(g.title)}${hrs ? ' (' + hrs + ' jugadas)' : ''}">
          ${thumb}
          <span class="quick-pill-name">${esc(g.title)}</span>
          ${hrs ? `<span class="quick-pill-hrs">${esc(hrs)}</span>` : ''}
        </button>
      `;
    }).join('');

    container.querySelectorAll('.quick-pill').forEach(btn => {
      btn.addEventListener('click', async () => {
        const g = state.games.find(x => x.id === btn.dataset.id);
        if (!g) return;
        focusGame(g, true);
        try {
          const r = await api(`/api/games/${encodeURIComponent(g.id)}/launch`, { method: 'POST' });
          toast(r.message || `Lanzando ${g.title}...`);
        } catch (e) {
          toast(`Error lanzando: ${e.message}`);
        }
      });
    });

    strip.classList.add('visible');
  }

  async function loadLibrary() {
    try {
      const data = await api('/api/games');
      state.games = data.games || [];
      renderQuickLaunch();
      renderLibrary();
      populateOptimizerSelect();
    } catch (e) {
      toast(`Error cargando biblioteca: ${e.message}`);
    }
  }

  function renderLibrary() {
    const q = state.search.toLowerCase().trim();
    const filtered = state.games.filter(g => {
      if (q) {
        const hay = `${g.title} ${g.platform} ${g.account_label || ''} ${g.anticheat_name || ''}`.toLowerCase();
        if (!hay.includes(q)) return false;
      }
      switch (state.filter) {
        case 'installed': return g.installed;
        case 'linux': return g.linux_playable;
        case 'winonly': return !g.linux_playable;
        case 'steam': return g.platform === 'steam';
        case 'epic': return g.platform === 'epic';
        case 'ubisoft': return g.platform === 'ubisoft';
        case 'sandbox': return g.platform === 'sandbox';
        default: return true;
      }
    });

    state.filteredGames = filtered;

    const installedCount = state.games.filter(g => g.installed).length;
    const statsEl = document.getElementById('lib-stats');
    if (statsEl) {
      statsEl.textContent = `${filtered.length} juegos · ${installedCount} instalados`;
    }

    const track = document.getElementById('games-carousel');
    if (!track) return;

    if (!filtered.length) {
      track.innerHTML = `<div style="padding:32px; color:var(--muted); font-size:13px;">No hay juegos que coincidan con el filtro actual.</div>`;
      focusGame(null, false);
      return;
    }

    track.innerHTML = filtered.map(g => {
      const coverHtml = g.cover_url
        ? `<img src="${esc(g.cover_url)}" loading="lazy" alt="${esc(g.title)}" data-step="0" onerror="
            const s = Number(this.dataset.step || 0);
            if (s === 0 && this.src.includes('library_600x900.jpg')) {
              this.dataset.step = '1';
              this.src = this.src.replace('library_600x900.jpg', 'header.jpg');
            } else if (s === 1 && this.src.includes('header.jpg')) {
              this.dataset.step = '2';
              this.src = this.src.replace('header.jpg', 'capsule_616x353.jpg');
            } else {
              this.style.display='none';
              this.nextElementSibling.style.display='flex';
            }
           " />
           <div class="poster-fallback" style="display:none;">
             <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7"><rect x="2" y="6" width="20" height="12" rx="3"></rect><path d="M6 12h4M8 10v4M15 11h.01M18 13h.01"></path></svg>
             <span style="font-size:12px; font-weight:600; color:var(--text);">${esc(g.title)}</span>
           </div>`
        : `<div class="poster-fallback">
             <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7"><rect x="2" y="6" width="20" height="12" rx="3"></rect><path d="M6 12h4M8 10v4M15 11h.01M18 13h.01"></path></svg>
             <span style="font-size:12px; font-weight:600; color:var(--text);">${esc(g.title)}</span>
           </div>`;

      return `
        <div class="poster-item" data-id="${esc(g.id)}">
          <div class="poster-frame">
            ${coverHtml}
          </div>
          <div class="poster-label" title="${esc(g.title)}">${esc(g.title)}</div>
        </div>
      `;
    }).join('');

    track.querySelectorAll('.poster-item').forEach(item => {
      item.addEventListener('click', () => {
        const g = filtered.find(x => x.id === item.dataset.id);
        if (g) focusGame(g, true);
      });
      item.addEventListener('dblclick', () => {
        const g = filtered.find(x => x.id === item.dataset.id);
        if (g) {
          focusGame(g, false);
          launchFocusedGame();
        }
      });
    });

    // Keep previously focused game if still visible, otherwise focus first
    const existing = filtered.find(x => x.id === state.focusedGameId);
    focusGame(existing || filtered[0], false);
  }

  // Carousel scroll buttons & wheel horizontal scroll
  const carouselEl = document.getElementById('games-carousel');
  if (carouselEl) {
    carouselEl.addEventListener('wheel', e => {
      if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) {
        e.preventDefault();
        carouselEl.scrollLeft += e.deltaY * 1.4;
      }
    }, { passive: false });
  }

  const btnLeft = document.getElementById('btn-carousel-left');
  if (btnLeft && carouselEl) {
    btnLeft.addEventListener('click', () => {
      carouselEl.scrollBy({ left: -440, behavior: 'smooth' });
    });
  }
  const btnRight = document.getElementById('btn-carousel-right');
  if (btnRight && carouselEl) {
    btnRight.addEventListener('click', () => {
      carouselEl.scrollBy({ left: 440, behavior: 'smooth' });
    });
  }

  // Keyboard navigation in Library view
  document.addEventListener('keydown', e => {
    const tag = (e.target && e.target.tagName) || '';
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;
    const libView = document.getElementById('view-library');
    if (!libView || !libView.classList.contains('active')) return;
    if (document.getElementById('game-drawer-backdrop')?.classList.contains('open')) {
      if (e.key === 'Escape') closeDrawer();
      return;
    }
    if (!state.filteredGames.length) return;

    const idx = state.filteredGames.findIndex(x => x.id === state.focusedGameId);
    if (e.key === 'ArrowRight') {
      e.preventDefault();
      const next = state.filteredGames[Math.min(state.filteredGames.length - 1, idx + 1)];
      if (next) focusGame(next, true);
    } else if (e.key === 'ArrowLeft') {
      e.preventDefault();
      const prev = state.filteredGames[Math.max(0, idx - 1)];
      if (prev) focusGame(prev, true);
    } else if (e.key === 'Enter' && state.selectedGame) {
      e.preventDefault();
      launchFocusedGame();
    }
  });

  // Hero Play / Optimize / Switches / Details
  async function launchFocusedGame() {
    if (!state.selectedGame) return;
    try {
      const r = await api(`/api/games/${encodeURIComponent(state.selectedGame.id)}/launch`, {
        method: 'POST',
      });
      toast(r.message || `Lanzando ${state.selectedGame.title}...`);
    } catch (e) {
      toast(`Error lanzando: ${e.message}`);
    }
  }

  document.getElementById('btn-hero-play').addEventListener('click', launchFocusedGame);

  document.getElementById('btn-hero-opt').addEventListener('click', () => {
    if (!state.selectedGame) return;
    const gid = state.selectedGame.id;
    document.querySelector('.nav-btn[data-view="optimizer"]').click();
    const sel = document.getElementById('opt-game-select');
    if (sel) sel.value = gid;
  });

  async function saveInlineSwitches(changedLabel, val) {
    if (!state.selectedGame) return;
    const body = {
      mangohud: document.getElementById('hero-mangohud').checked,
      gamemode: document.getElementById('hero-gamemode').checked,
      custom_env: state.selectedGame.custom_env || null,
    };
    try {
      await api(`/api/games/${encodeURIComponent(state.selectedGame.id)}/settings`, {
        method: 'POST',
        body: JSON.stringify(body),
      });
      Object.assign(state.selectedGame, body);
      toast(`${changedLabel} ${val ? 'activado' : 'desactivado'} para ${state.selectedGame.title}`);
    } catch (e) {
      toast(`Error guardando ajuste: ${e.message}`);
    }
  }

  document.getElementById('hero-mangohud').addEventListener('change', e => {
    saveInlineSwitches('MangoHud', e.target.checked);
  });
  document.getElementById('hero-gamemode').addEventListener('change', e => {
    saveInlineSwitches('GameMode', e.target.checked);
  });

  // Filter & Search
  document.querySelectorAll('#filter-pills .pill').forEach(p => {
    p.addEventListener('click', () => {
      document.querySelectorAll('#filter-pills .pill').forEach(x => x.classList.remove('active'));
      p.classList.add('active');
      state.filter = p.dataset.filter;
      renderLibrary();
    });
  });

  document.getElementById('lib-search').addEventListener('input', e => {
    state.search = e.target.value;
    renderLibrary();
  });

  document.getElementById('btn-refresh-all').addEventListener('click', () => {
    loadLibrary();
    loadSystemStatus();
    pollHardware();
    toast('Biblioteca y telemetría actualizadas');
  });

  document.getElementById('btn-sync-compat').addEventListener('click', async () => {
    toast('Sincronizando AreWeAntiCheatYet y ProtonDB en vivo...');
    try {
      const r = await api('/api/compat/sync', { method: 'POST' });
      toast(r.message || 'Compatibilidad actualizada');
      await loadLibrary();
    } catch (e) {
      toast(`Error sincronizando: ${e.message}`);
    }
  });

  // ---------------- DETAILS DRAWER ----------------
  function openDrawer(g) {
    if (!g) return;
    state.selectedGame = g;
    document.getElementById('drawer-title').textContent = g.title;
    document.getElementById('drawer-plat').textContent = g.platform.toUpperCase();
    document.getElementById('drawer-acc').textContent = g.account_label || '-';
    document.getElementById('drawer-ac').textContent = g.anticheat_name
      ? `${g.anticheat_name} (${g.anticheat_status || 'info'})`
      : 'Ninguno detectado';
    document.getElementById('drawer-path').textContent = g.install_dir || g.launch_cmd || 'No instalado localmente';
    document.getElementById('drawer-env').value = g.custom_env || '';

    const badges = [];
    badges.push(`<span class="tier-chip tier-unknown">${esc(g.platform.toUpperCase())}</span>`);
    if (g.protondb_tier) {
      badges.push(`<span class="tier-chip tier-${esc(g.protondb_tier)}">ProtonDB: ${esc(g.protondb_tier.toUpperCase())}</span>`);
    }
    if (!g.linux_playable) {
      badges.push(`<span class="tier-chip tier-winonly">Solo Windows</span>`);
    }
    document.getElementById('drawer-badges').innerHTML = badges.join('');
    document.getElementById('game-drawer-backdrop').classList.add('open');
  }

  function closeDrawer() {
    document.getElementById('game-drawer-backdrop').classList.remove('open');
  }

  document.getElementById('btn-hero-details').addEventListener('click', () => {
    if (state.selectedGame) openDrawer(state.selectedGame);
  });
  document.getElementById('btn-drawer-close').addEventListener('click', closeDrawer);
  document.getElementById('game-drawer-backdrop').addEventListener('click', e => {
    if (e.target.id === 'game-drawer-backdrop') closeDrawer();
  });

  document.getElementById('btn-drawer-save-cfg').addEventListener('click', async () => {
    if (!state.selectedGame) return;
    const body = {
      mangohud: document.getElementById('hero-mangohud').checked,
      gamemode: document.getElementById('hero-gamemode').checked,
      custom_env: document.getElementById('drawer-env').value.trim() || null,
    };
    try {
      await api(`/api/games/${encodeURIComponent(state.selectedGame.id)}/settings`, {
        method: 'POST',
        body: JSON.stringify(body),
      });
      Object.assign(state.selectedGame, body);
      toast('Variables de entorno guardadas');
    } catch (e) {
      toast(`Error: ${e.message}`);
    }
  });

  // ---------------- CONSOLE MODE & DUAL-BOOT ----------------
  async function triggerWinConsole(game, label) {
    const host = state.system?.hostname || 'este equipo';
    if (!confirm(`¿Reiniciar ${host} hacia Windows 11 en Modo Consola (${label} + Steam + Discord, volviendo a Linux al cerrar el juego)?`)) return;
    try {
      const r = await api('/api/os/gta-console', { method: 'POST', body: JSON.stringify({ game }) });
      toast(r.message);
    } catch (e) {
      toast(`Error: ${e.message}`);
    }
  }
  const gtaBtn = document.getElementById('btn-gta-console');
  if (gtaBtn) gtaBtn.addEventListener('click', () => triggerWinConsole('gtav', 'GTA V Online'));
  const nrBtn = document.getElementById('btn-nr-console');
  if (nrBtn) nrBtn.addEventListener('click', () => triggerWinConsole('nightreign', 'Elden Ring Nightreign'));

  const osSwitchBtn = document.getElementById('btn-os-switch');
  if (osSwitchBtn) {
    osSwitchBtn.addEventListener('click', async () => {
      const targetName = state.system?.is_windows ? 'Linux Mint (Snow)' : 'Windows 11';
      if (!confirm(`¿Reiniciar ahora hacia ${targetName}?`)) return;
      try {
        const r = await api('/api/os/switch', { method: 'POST', body: JSON.stringify({}) });
        toast(r.message);
      } catch (e) {
        toast(`Error cambiando de SO: ${e.message}`);
      }
    });
  }

  // Handoff Banner actions
  document.getElementById('btn-handoff-launch').addEventListener('click', async () => {
    const h = state.system?.pending_handoff;
    if (!h) return;
    const match = state.games.find(g => g.id === h.game_id || (g.platform === h.platform && g.store_id === h.store_id));
    if (match) {
      try {
        const r = await api(`/api/games/${encodeURIComponent(match.id)}/launch`, { method: 'POST' });
        toast(r.message);
      } catch (e) {
        toast(`Error: ${e.message}`);
      }
    } else {
      toast(`Busca "${h.game_title}" en la biblioteca para lanzarlo.`);
      document.getElementById('lib-search').value = h.game_title || '';
      state.search = h.game_title || '';
      renderLibrary();
    }
    await api('/api/os/handoff/clear', { method: 'POST' });
    document.getElementById('handoff-banner').classList.remove('visible');
  });

  document.getElementById('btn-handoff-dismiss').addEventListener('click', async () => {
    await api('/api/os/handoff/clear', { method: 'POST' });
    document.getElementById('handoff-banner').classList.remove('visible');
  });

  // ---------------- REAL HARDWARE OPTIMIZER ----------------
  function populateOptimizerSelect() {
    const sel = document.getElementById('opt-game-select');
    if (!sel) return;
    const prev = sel.value;
    const installed = state.games.filter(g => g.installed);
    sel.innerHTML = installed
      .map(g => `<option value="${esc(g.id)}">${esc(g.title)} (${esc(g.platform.toUpperCase())})</option>`)
      .join('');
    if (prev && installed.some(g => g.id === prev)) sel.value = prev;
  }

  function renderOptRun() {
    const run = state.currentOptRun;
    if (!run) return;
    document.getElementById('opt-workspace').style.display = 'block';
    document.getElementById('opt-engine-name').textContent = run.engine;
    document.getElementById('opt-bottleneck-box').innerHTML = run.bottleneck
      ? `<strong>Diagnóstico real:</strong> ${esc(run.bottleneck)}`
      : 'Ejecutando análisis automático de hardware y archivos de configuración...';

    document.getElementById('btn-opt-revert').style.display =
      (run.backup_files && run.backup_files.length) || (run.diffs && run.diffs.length) ? 'inline-flex' : 'none';

    const b = run.baseline;
    const v = run.verified;
    const deltaHtml = (before, after, unit, invert = false) => {
      if (before == null || after == null || before === 0) return '';
      const diff = after - before;
      const pct = Math.round((diff / before) * 100);
      const good = invert ? diff <= 0 : diff >= 0;
      const sign = diff > 0 ? '+' : '';
      return `<div class="metric-delta ${good ? 'delta-pos' : 'delta-neg'}">${sign}${diff.toFixed(1)} ${unit} (${sign}${pct}%)</div>`;
    };

    const cards = [
      {
        label: 'FPS Promedio',
        val: v ? `${v.fps_avg}` : (b ? `${b.fps_avg}` : '--'),
        sub: b && v ? `Base: ${b.fps_avg} FPS` : (b ? `Fuente: ${b.source}` : 'Sin medir aún'),
        delta: b && v ? deltaHtml(b.fps_avg, v.fps_avg, 'FPS') : '',
      },
      {
        label: '1% Low (Estabilidad)',
        val: v ? `${v.fps_1_low}` : (b ? `${b.fps_1_low}` : '--'),
        sub: b && v ? `Base: ${b.fps_1_low} FPS` : 'Control de tirones',
        delta: b && v ? deltaHtml(b.fps_1_low, v.fps_1_low, 'FPS') : '',
      },
      {
        label: 'VRAM Pico Medido',
        val: v ? `${v.vram_peak_mib} MiB` : (b ? `${b.vram_peak_mib} MiB` : '--'),
        sub: b && v
          ? `Base: ${b.vram_peak_mib} MiB`
          : (state.hw?.vram_total_mib
              ? `Límite seguro (85%): ${Math.round(state.hw.vram_total_mib * 0.85)} MiB`
              : 'Límite seguro: 85% VRAM'),
        delta: b && v ? deltaHtml(b.vram_peak_mib, v.vram_peak_mib, 'MiB', true) : '',
      },
      {
        label: 'Uso GPU / Temp Pico',
        val: v ? `${v.gpu_util_avg}% · ${v.temp_peak_c}°C` : (b ? `${b.gpu_util_avg}% · ${b.temp_peak_c}°C` : '--'),
        sub: b && v ? `Base: ${b.gpu_util_avg}%` : 'Muestreo de hardware (500ms)',
        delta: '',
      },
    ];

    document.getElementById('opt-metrics-compare').innerHTML = cards.map(c => `
      <div class="metric-box">
        <div class="metric-label">${esc(c.label)}</div>
        <div class="metric-value">${esc(c.val)}</div>
        ${c.delta}
        <div style="font-size:11px; color:var(--muted); margin-top:4px;">${esc(c.sub)}</div>
      </div>
    `).join('');

    document.getElementById('opt-configs-list').innerHTML = state.currentOptConfigs.length
      ? state.currentOptConfigs.map(cf => `
          <div style="padding:10px 12px; background:var(--surface); border:1px solid var(--border); border-radius:9px;">
            <div style="display:flex; justify-content:space-between; gap:8px;">
              <strong style="font-size:12.5px;">${esc(cf.engine)} (${esc(cf.format.toUpperCase())})</strong>
              <span class="status-chip ${cf.backup_exists ? 'status-ok' : 'status-warn'}" style="font-size:10.5px;">
                ${cf.backup_exists ? 'Respaldo .bak listo' : 'Sin respaldo previo'}
              </span>
            </div>
            <div class="mono" style="color:var(--muted); font-size:11.5px; margin-top:4px; word-break:break-all;">${esc(cf.path)}</div>
            <div style="font-size:11px; color:var(--muted); margin-top:4px;">${Object.keys(cf.current_values || {}).length} parámetros leídos</div>
          </div>
        `).join('')
      : '<div style="color:var(--muted); font-size:12.5px;">No se detectaron archivos .ini/.xml aún (ejecuta el juego una vez para que cree sus configuraciones, o se optimizará la capa DXVK/Proton).</div>';

    const tbody = document.getElementById('opt-diff-tbody');
    tbody.innerHTML = run.diffs && run.diffs.length
      ? run.diffs.map(d => `
          <tr>
            <td class="mono">${esc(d.key)}</td>
            <td class="mono" style="color:var(--muted);">${esc(d.before)}</td>
            <td class="mono" style="color:#86efac; font-weight:600;">${esc(d.after)}</td>
            <td>${esc(d.reason)}</td>
          </tr>
        `).join('')
      : '<tr><td colspan="4" style="color:var(--muted);">Aún no se han aplicado modificaciones a archivos.</td></tr>';
  }

  document.getElementById('btn-opt-auto').addEventListener('click', async () => {
    const gameId = document.getElementById('opt-game-select').value;
    if (!gameId) return toast('Selecciona un juego instalado primero.');
    const targetFps = parseInt(document.getElementById('opt-target-fps').value, 10) || 60;
    const runBenchmark = document.getElementById('opt-run-bench').checked;
    const btn = document.getElementById('btn-opt-auto');
    btn.disabled = true;

    try {
      const res = await api('/api/optimizer/auto', {
        method: 'POST',
        body: JSON.stringify({
          game_id: gameId,
          target_fps: targetFps,
          run_benchmark: runBenchmark,
        }),
      });
      const runId = res.run_id;
      document.getElementById('opt-workspace').style.display = 'block';
      document.getElementById('opt-bench-progress').style.display = 'block';
      document.getElementById('opt-bench-msg').textContent = 'Iniciando optimización automática...';
      document.getElementById('opt-bench-pct').textContent = '5%';
      document.getElementById('opt-bench-bar').style.width = '5%';

      clearInterval(state.benchPollTimer);
      state.benchPollTimer = setInterval(async () => {
        try {
          const st = await api(`/api/optimizer/status/${encodeURIComponent(runId)}`);
          const gpCtrl = document.getElementById('opt-gameplay-controls');
          if (st.active) {
            document.getElementById('opt-bench-msg').textContent = st.active.message;
            document.getElementById('opt-bench-pct').textContent = `${st.active.progress_pct}%`;
            document.getElementById('opt-bench-bar').style.width = `${st.active.progress_pct}%`;
            if (gpCtrl) gpCtrl.style.display = st.active.waiting_for_gameplay ? 'flex' : 'none';
          }
          if (st.configs) state.currentOptConfigs = st.configs;
          if (st.run) {
            state.currentOptRun = st.run;
            renderOptRun();
          }
          if (!st.active || !st.active.running) {
            clearInterval(state.benchPollTimer);
            btn.disabled = false;
            if (gpCtrl) gpCtrl.style.display = 'none';
            loadOptimizerHistory();
            toast(st.active?.phase === 'error' ? st.active.message : 'Optimización real finalizada');
          }
        } catch (_) {}
      }, 900);
    } catch (e) {
      btn.disabled = false;
      toast(`Error iniciando optimizador: ${e.message}`);
    }
  });

  document.getElementById('btn-opt-trigger-now').addEventListener('click', async () => {
    try {
      await api('/api/optimizer/trigger', { method: 'POST', body: JSON.stringify({}) });
      toast('Captura real de 30s iniciada — juega con normalidad');
    } catch (e) {
      toast(`Error: ${e.message}`);
    }
  });

  document.getElementById('btn-opt-cancel').addEventListener('click', async () => {
    try {
      await api('/api/optimizer/cancel', { method: 'POST', body: JSON.stringify({}) });
      toast('Cancelando sesión del optimizador...');
    } catch (e) {
      toast(`Error: ${e.message}`);
    }
  });

  document.getElementById('btn-opt-revert').addEventListener('click', async () => {
    if (!state.currentOptRun) return;
    if (!confirm('¿Restaurar exactamente los archivos originales desde .hermes.bak?')) return;
    try {
      const res = await api(`/api/optimizer/revert/${encodeURIComponent(state.currentOptRun.id)}`, { method: 'POST' });
      state.currentOptRun = res.run;
      renderOptRun();
      loadOptimizerHistory();
      toast('Configuración original restaurada');
    } catch (e) {
      toast(`Error revirtiendo: ${e.message}`);
    }
  });

  async function loadOptimizerHistory() {
    try {
      const data = await api('/api/optimizer/runs');
      const runs = data.runs || [];
      const tbody = document.getElementById('opt-history-tbody');
      tbody.innerHTML = runs.length
        ? runs.map(r => `
            <tr>
              <td><strong>${esc(r.game_title)}</strong></td>
              <td>${esc(r.engine)}</td>
              <td style="font-size:12px; color:var(--muted);">${esc(r.bottleneck || '-')}</td>
              <td class="mono">${r.baseline ? `${r.baseline.fps_avg} FPS / ${r.baseline.vram_peak_mib} MiB` : '-'}</td>
              <td class="mono">${r.verified ? `${r.verified.fps_avg} FPS / ${r.verified.vram_peak_mib} MiB` : '-'}</td>
              <td><span class="status-chip ${r.status === 'reverted' ? 'status-warn' : 'status-ok'}">${esc(r.status)}</span></td>
              <td><button class="btn btn-sm btn-opt-load-hist" data-id="${esc(r.id)}">Abrir</button></td>
            </tr>
          `).join('')
        : '<tr><td colspan="7" style="color:var(--muted);">Aún no hay sesiones del optimizador registradas.</td></tr>';

      tbody.querySelectorAll('.btn-opt-load-hist').forEach(btn => {
        btn.addEventListener('click', () => {
          const found = runs.find(x => x.id === btn.dataset.id);
          if (found) {
            state.currentOptRun = found;
            renderOptRun();
          }
        });
      });
    } catch (_) {}
  }

  // ---------------- QUARANTINE & DEVSECOPS ----------------
  document.getElementById('btn-q-start').addEventListener('click', async () => {
    const sourceType = document.getElementById('q-source-type').value;
    const source = document.getElementById('q-source-input').value.trim();
    if (!source) return toast('Ingresa un enlace de Google Drive o una ruta local.');

    try {
      const res = await api('/api/quarantine/start', {
        method: 'POST',
        body: JSON.stringify({ source, source_type: sourceType }),
      });
      state.activeQJobId = res.job.id;
      document.getElementById('q-active-panel').style.display = 'block';
      pollQuarantineJob();
      clearInterval(state.qPollTimer);
      state.qPollTimer = setInterval(pollQuarantineJob, 1200);
      toast('Cuarentena DevSecOps iniciada');
    } catch (e) {
      toast(`Error: ${e.message}`);
    }
  });

  async function pollQuarantineJob() {
    if (!state.activeQJobId) return;
    try {
      const data = await api(`/api/quarantine/job/${encodeURIComponent(state.activeQJobId)}`);
      const j = data.job;
      document.getElementById('q-active-stage').textContent = `${j.stage} (${j.status.toUpperCase()})`;
      document.getElementById('q-active-pct').textContent = `${j.progress}%`;
      document.getElementById('q-active-bar').style.width = `${j.progress}%`;
      const logBox = document.getElementById('q-active-logs');
      logBox.textContent = (j.logs || []).join('\n');
      logBox.scrollTop = logBox.scrollHeight;

      if (['clean', 'malicious', 'error'].includes(j.status)) {
        clearInterval(state.qPollTimer);
        loadQuarantineHistory();
        if (j.status === 'clean') {
          loadLibrary();
          toast('Juego auditado limpio y añadido a tu biblioteca en Doble Sandbox');
        } else if (j.status === 'malicious') {
          toast('ALERTA: Amenaza detectada y destruida en cuarentena');
        }
      }
    } catch (_) {}
  }

  async function loadQuarantineHistory() {
    try {
      const data = await api('/api/quarantine/jobs');
      const jobs = data.jobs || [];
      const tbody = document.getElementById('q-history-tbody');
      tbody.innerHTML = jobs.length
        ? jobs.map(j => `
            <tr>
              <td class="mono">${esc((j.created_at || '').slice(0, 19).replace('T', ' '))}</td>
              <td style="max-width:240px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap;" title="${esc(j.source)}">${esc(j.source)}</td>
              <td>${esc(j.av_result || j.stage)}</td>
              <td class="mono" style="font-size:11px;">${esc((j.sha256 || '-').slice(0, 18))}${j.sha256 ? '...' : ''}</td>
              <td><span class="status-chip ${j.status === 'clean' ? 'status-ok' : (j.status === 'malicious' ? 'status-err' : 'status-warn')}">${esc(j.status.toUpperCase())}</span></td>
            </tr>
          `).join('')
        : '<tr><td colspan="5" style="color:var(--muted);">No hay auditorías registradas todavía.</td></tr>';
    } catch (_) {}
  }

  // ---------------- ACCOUNTS (EPIC MULTI-ACCOUNT & UBISOFT) ----------------
  document.getElementById('btn-epic-open-login').addEventListener('click', () => {
    window.open('https://legendary.gl/epiclogin', '_blank');
    toast('Copia el valor de authorizationCode y pégalo aquí');
  });

  document.getElementById('btn-epic-add').addEventListener('click', async () => {
    const label = document.getElementById('epic-label-input').value.trim() || 'Cuenta Epic';
    const authCode = document.getElementById('epic-code-input').value.trim();
    if (!authCode) return toast('Pega el authorizationCode de Epic Games.');
    try {
      await api('/api/epic/accounts', {
        method: 'POST',
        body: JSON.stringify({ label, auth_code: authCode, import_heroic: false }),
      });
      document.getElementById('epic-label-input').value = '';
      document.getElementById('epic-code-input').value = '';
      toast(`Cuenta "${label}" vinculada con éxito`);
      await loadEpicAccounts();
      await loadLibrary();
    } catch (e) {
      toast(`Error vinculando Epic: ${e.message}`);
    }
  });

  document.getElementById('btn-epic-import-heroic').addEventListener('click', async () => {
    try {
      await api('/api/epic/accounts', {
        method: 'POST',
        body: JSON.stringify({ label: 'Epic (Importada Heroic)', auth_code: null, import_heroic: true }),
      });
      toast('Sesión de Epic importada desde Heroic');
      await loadEpicAccounts();
      await loadLibrary();
    } catch (e) {
      toast(`Error importando Heroic: ${e.message}`);
    }
  });

  async function loadEpicAccounts() {
    try {
      const data = await api('/api/epic/accounts');
      const accounts = data.accounts || [];
      const box = document.getElementById('epic-accounts-list');
      box.innerHTML = accounts.length
        ? accounts.map(a => `
            <div style="display:flex; align-items:center; justify-content:space-between; padding:10px 12px; background:var(--surface); border:1px solid var(--border); border-radius:9px;">
              <div>
                <div style="font-weight:600;">${esc(a.label)} ${a.display_name ? `<span style="color:var(--crimson); font-size:12px;">(${esc(a.display_name)})</span>` : ''}</div>
                <div style="font-size:11.5px; color:var(--muted);">${a.authenticated ? 'Sesión activa aislada' : 'Sin autenticar'}</div>
              </div>
              <div style="display:flex; gap:6px;">
                <button class="btn btn-sm btn-epic-sync" data-id="${esc(a.id)}">Sincronizar</button>
                <button class="btn btn-danger btn-sm btn-epic-del" data-id="${esc(a.id)}">Quitar</button>
              </div>
            </div>
          `).join('')
        : '<div style="color:var(--muted); font-size:12.5px;">Aún no hay cuentas Epic vinculadas. Puedes añadir todas las que quieras sin cerrar sesión.</div>';

      box.querySelectorAll('.btn-epic-sync').forEach(b => {
        b.addEventListener('click', async () => {
          toast('Sincronizando catálogo Epic...');
          try {
            const r = await api(`/api/epic/accounts/${encodeURIComponent(b.dataset.id)}/sync`, { method: 'POST' });
            toast(r.message);
            loadLibrary();
          } catch (e) {
            toast(`Error: ${e.message}`);
          }
        });
      });

      box.querySelectorAll('.btn-epic-del').forEach(b => {
        b.addEventListener('click', async () => {
          if (!confirm('¿Desvincular esta cuenta Epic de Hermes?')) return;
          await api(`/api/epic/accounts/${encodeURIComponent(b.dataset.id)}`, { method: 'DELETE' });
          loadEpicAccounts();
          loadLibrary();
        });
      });
    } catch (_) {}
  }

  document.getElementById('btn-ubisoft-launch').addEventListener('click', async () => {
    try {
      const r = await api('/api/ubisoft/launch', { method: 'POST' });
      toast(r.message);
    } catch (e) {
      toast(`Error Ubisoft: ${e.message}`);
    }
  });

  // ---------------- AUTO-UPDATER (GITHUB RELEASES + SHA-256) ----------------
  let latestUpdateInfo = null;
  async function checkUpdatesSilent() {
    try {
      const u = await api('/api/update/check');
      latestUpdateInfo = u;
      const pill = document.getElementById('btn-update-pill');
      const lbl = document.getElementById('update-pill-label');
      if (pill && u.update_available) {
        if (lbl) lbl.textContent = `v${u.latest_version}`;
        pill.title = `Nueva versión v${u.latest_version} disponible (actual: v${u.current_version}). Clic para descargar y verificar SHA-256.`;
        pill.style.display = 'inline-flex';
      }
    } catch (_) {}
  }

  const updatePillBtn = document.getElementById('btn-update-pill');
  if (updatePillBtn) {
    updatePillBtn.addEventListener('click', async () => {
      if (!latestUpdateInfo || !latestUpdateInfo.update_available) return;
      if (!confirm(`¿Descargar e instalar Hermes v${latestUpdateInfo.latest_version} ahora?\n\nLa integridad del archivo se verificará automáticamente con SHA-256.`)) return;
      updatePillBtn.disabled = true;
      toast(`Descargando Hermes v${latestUpdateInfo.latest_version} y verificando SHA-256...`);
      try {
        const r = await api('/api/update/apply', { method: 'POST' });
        toast(r.message || 'Actualización instalada');
        updatePillBtn.style.display = 'none';
      } catch (e) {
        toast(`Error actualizando: ${e.message}`);
        updatePillBtn.disabled = false;
      }
    });
  }

  // ---------------- UI HEARTBEAT & CLEAN SHUTDOWN ON X ----------------
  function sendHeartbeat() {
    api('/api/heartbeat', { method: 'POST' }).catch(() => {});
  }
  window.addEventListener('beforeunload', () => {
    try {
      navigator.sendBeacon(`/api/shutdown?token=${encodeURIComponent(TOKEN)}`);
    } catch (_) {}
  });

  // ---------------- BOOT ----------------
  sendHeartbeat();
  setInterval(sendHeartbeat, 2500);
  loadSystemStatus();
  loadLibrary();
  pollHardware();
  setInterval(pollHardware, 2500);
  setTimeout(checkUpdatesSilent, 2500);
})();
