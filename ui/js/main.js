/* Main screens: dark standby guard screen, Home, multi-camera view, Events, Zones. */
(function () {
  "use strict";
  var NK = window.NK, state = NK.state, bridge = NK.bridge;
  var t = NK.t, esc = NK.esc, ic = NK.ic, fmtTime = NK.fmtTime, fmtElapsed = NK.fmtElapsed;

  function fmtAgo(ms, lang) {
    if (!ms) return "";
    var diff = Math.max(0, Date.now() - ms);
    var mins = Math.floor(diff / 60000);
    if (mins < 1) return lang === "ru" ? "только что" : "just now";
    if (mins < 60) return mins + " " + (lang === "ru" ? "мин назад" : "min ago");
    var hours = Math.floor(mins / 60);
    if (hours < 24) return hours + " " + (lang === "ru" ? "ч назад" : "h ago");
    return Math.floor(hours / 24) + " " + (lang === "ru" ? "дн назад" : "d ago");
  }

  function displayPlace(raw, lang) {
    var name = raw || state.place || "";
    if (!name || name === "Камера 1" || name === "Camera 1") return lang === "en" ? "Camera 1" : "Камера 1";
    return name;
  }

  window.onDeviceGuardResult = function (res) {
    if (res && !res.ok) NK.toast(res.error || "Error");
    NK.render();
  };

  function cameraGridHtml(core) {
    var lang = state.lang;
    var armed = (core.guard || "off") === "armed";
    var devices = (core.devices || []).filter(function (d) { return d.role !== "Console"; });
    var remoteSite = null;
    if (state.role === "Console" && bridge && bridge.getProfileState) {
      try {
        var prof = JSON.parse(bridge.getProfileState());
        var act = (prof.sites || []).filter(function (s) { return s.active; })[0];
        if (act && !act.is_current && act.system_id && act.system_id.indexOf("pending-") !== 0) {
          remoteSite = act;
          devices = (act.peers || []).filter(function (d) { return d.role !== "Console"; });
        }
      } catch (e) {}
    }
    if (remoteSite) {
      var fresh = remoteSite.last_seen_ms && Date.now() - remoteSite.last_seen_ms < 90000;
      return '<div class="card" style="margin-bottom:10px"><div class="row"><span class="label">📍 ' + esc(remoteSite.name) +
        '<span class="sub">' + (fresh ? (lang === "ru" ? "На связи с хабом объекта" : "Connected to site hub") : (lang === "ru" ? "Показан кэш объекта · " : "Cached site data · ") + fmtAgo(remoteSite.last_seen_ms, lang)) + '</span></span>' +
        '<button class="btn sm secondary" onclick="NokcamBridge.setActiveSite(\'' + esc(remoteSite.id) + '\');NokcamUI.renderHome()">' + (lang === "ru" ? "Обновить" : "Refresh") + '</button></div></div>' +
        (devices.length ? '<div class="cam-grid">' + devices.map(function (d) {
          var isOn = !!d.online && (!d.last_seen_ms || Date.now() - d.last_seen_ms < 90000);
          return '<div class="cam-tile"><div class="cam-tile-empty">' + ic("camera") + '<span>' + (isOn ? (lang === "ru" ? "Камера на связи" : "Online") : (lang === "ru" ? "Нет связи" : "Offline")) + '</span></div>' +
            '<div class="cam-tile-meta"><b>' + esc(d.name) + '</b><span class="standby-conn ' + (isOn ? "ok" : "err") + '"><i></i>' + esc(d.zone || "") + '</span></div></div>';
        }).join("") + '</div>' : '<p class="muted">' + (lang === "ru" ? "В этом объекте пока нет камер." : "No cameras in this site yet.") + '</p>');
    }
    var localZone = state.pairZone || (lang === "ru" ? "Основная" : "Main");
    var groups = {};
    var order = [];
    function pushZone(z) { if (!groups[z]) { groups[z] = []; order.push(z); } }
    if (bridge && bridge.getLocalRole && bridge.getLocalRole() !== "Console") {
      pushZone(localZone);
      var localFrame = NK.getLastCamFrame ? NK.getLastCamFrame() : "";
      var localSrc = localFrame ? "data:image/jpeg;base64," + localFrame : "";
      if (!localSrc && bridge && bridge.getLocalCover) {
        try { localSrc = bridge.getLocalCover() || ""; } catch (e) {}
      }
      var localCover = localSrc
        ? '<div class="cam-cover"><span class="cam-cover-dot"><i></i></span><img src="' + localSrc + '" alt=""></div>'
        : '<div class="cam-tile-empty">' + ic("camera") + '<span>' + (lang === "ru" ? "Камера на связи" : "Camera ready") + '</span></div>';
      groups[localZone].push(
        '<div class="cam-tile' + (state.expandedCam === "local" ? " expanded" : "") + '" onclick="NokcamUI.toggleCamTile(\'local\')">' +
        localCover +
        '<div class="cam-tile-meta"><b>' + esc(displayPlace(core.place_name, lang)) + '</b>' +
        '<div class="cam-tile-sub"><span class="standby-conn local"><i></i>' + (lang === "ru" ? "Это устройство" : "This device") + "</span>" +
        '<button type="button" class="chip cam-guard-chip' + (armed ? " active" : "") + '" onclick="event.stopPropagation();NokcamUI.toggleLocalGuard()">' +
        (armed ? (lang === "ru" ? "Охрана вкл" : "Armed") : (lang === "ru" ? "Снята" : "Off")) + '</button></div></div></div>'
      );
    }
    // If this device is paired with a hub, show the hub camera tile (reverse view).
    if (bridge && bridge.getPairedHubInfo) {
      try {
        var hubInfo = JSON.parse(bridge.getPairedHubInfo());
        if (hubInfo.paired) {
          var hubExpanded = state.expandedCam === "hub-cam";
          var hubActions = hubExpanded
            ? '<div class="cam-tile-actions">' +
              '<button class="btn sm secondary" onclick="event.stopPropagation();NokcamUI.hubCamLive()">' + ic("eye", true) + (lang === "ru" ? "Вживую" : "Live") + '</button>' +
              '<button class="btn sm secondary" onclick="event.stopPropagation();NokcamUI.checkHubLink()">' + ic("wifi", true) + (lang === "ru" ? "Связь" : "Link") + '</button></div>'
            : "";
          pushZone(localZone);
          groups[localZone].push(
            '<div class="cam-tile' + (hubExpanded ? " expanded" : "") + '" onclick="NokcamUI.toggleCamTile(\'hub-cam\')">' +
            '<div class="cam-tile-empty">' + ic("camera") + '<span>' + (lang === "ru" ? "Камера хаба" : "Hub camera") + "</span></div>" +
            '<div class="cam-tile-meta"><b>' + esc(hubInfo.name || (lang === "ru" ? "Головное устройство" : "Hub")) + '</b>' +
            '<span class="standby-conn local"><i></i>' + (lang === "ru" ? "Головное устройство" : "Hub device") + "</span></div>" + hubActions + "</div>"
          );
        }
      } catch (e) {}
    }
    // Peer cameras from the paired device list: direct P2P live stream even when the hub is unreachable.
    if (bridge && bridge.getPeerDirectory) {
      try {
        var dirPeers = JSON.parse(bridge.getPeerDirectory()).peers || [];
        var knownIds = devices.map(function (d) { return d.id; });
        dirPeers.forEach(function (p) {
          if (!p || !p.id || knownIds.indexOf(p.id) >= 0) return;
          var pKey = "peer:" + p.id;
          var pExpanded = state.expandedCam === pKey;
          var pActions = pExpanded
            ? '<div class="cam-tile-actions">' +
              '<button class="btn sm secondary" onclick="event.stopPropagation();NokcamUI.peerCamLive(\'' + esc(p.id) + '\')">' + ic("eye", true) + (lang === "ru" ? "Вживую" : "Live") + '</button></div>'
            : "";
          pushZone(p.zone || localZone);
          groups[p.zone || localZone].push(
            '<div class="cam-tile' + (pExpanded ? " expanded" : "") + '" onclick="NokcamUI.toggleCamTile(\'' + esc(pKey) + '\')">' +
            '<div class="cam-tile-empty">' + ic("camera") + '<span>' + (lang === "ru" ? "Прямой P2P" : "Direct P2P") + '</span></div>' +
            '<div class="cam-tile-meta"><b>' + esc(p.name || "Camera") + '</b>' +
            '<span class="standby-conn local"><i></i>' + (lang === "ru" ? "Соседняя камера" : "Peer camera") + "</span></div>" + pActions + "</div>"
          );
        });
      } catch (e) {}
    }
    for (var i = 0; i < devices.length; i++) {
      var d = devices[i];
      pushZone(d.zone || (lang === "ru" ? "Основная" : "Main"));
    }
    var multiZone = order.length > 1;
    var html = "";
    var zonesHtml = "";
    for (var z = 0; z < order.length; z++) {
      var zoneName = order[z];
      var zoneTiles = groups[zoneName];
      for (var j = 0; j < devices.length; j++) {
        var dev = devices[j];
        if ((dev.zone || (lang === "ru" ? "Основная" : "Main")) !== zoneName) continue;
        var thumb = bridge && bridge.getPeerThumb ? bridge.getPeerThumb(dev.id) : "";
        var expanded = state.expandedCam === dev.id;
        var camActions = expanded
          ? '<div class="cam-tile-actions">' +
            '<button class="btn sm secondary" onclick="event.stopPropagation();NokcamUI.remoteCamLive(\'' + esc(dev.id) + '\')">' + ic("eye", true) + (lang === "ru" ? "Вживую" : "Live") + '</button>' +
            '<button class="btn sm secondary" onclick="event.stopPropagation();NokcamUI.remoteCamSnapshot(\'' + esc(dev.id) + '\')">' + ic("camera", true) + (lang === "ru" ? "Снимок" : "Snapshot") + '</button>' +
            '<button class="btn sm secondary" onclick="event.stopPropagation();NokcamUI.remoteCamVoice(\'' + esc(dev.id) + '\')">' + ic("mic", true) + (lang === "ru" ? "Голосовое" : "Voice") + '</button>' +
            '<button class="btn sm secondary" onclick="event.stopPropagation();NokcamUI.checkCamLink(\'' + esc(dev.id) + '\')">' + ic("wifi", true) + (lang === "ru" ? "Связь" : "Link") + '</button>' +
            '<button class="btn sm secondary" onclick="event.stopPropagation();NokcamUI.remoteCamSwitch(\'' + esc(dev.id) + '\')">' + ic("switch-camera", true) + (lang === "ru" ? "Объектив" : "Lens") + '</button>' +
            '<button class="btn sm secondary" onclick="event.stopPropagation();NokcamUI.shareRemoteCamViaVps(\'' + esc(dev.id) + '\')">' + ic("share", true) + (lang === "ru" ? "Через VPS" : "Via VPS") + '</button>' +
            '<button class="btn sm ghost" onclick="event.stopPropagation();NokcamUI.renameRemoteCam(\'' + esc(dev.id) + '\')">' + ic("edit", true) + (lang === "ru" ? "Переименовать" : "Rename") + '</button>' +
            '<button class="btn sm ghost" onclick="event.stopPropagation();NokcamUI.remoteCamRemove(\'' + esc(dev.id) + '\')">' + ic("trash", true) + (lang === "ru" ? "Удалить" : "Remove") + '</button></div>'
          : "";
        // A node is considered online only if pinged within the last 90 s: the camera watchdog
        // runs in guard mode, and without this check a stale registry showed "Online · 22 h ago".
        var isOnline = !!dev.online && (!dev.last_seen_ms || Date.now() - dev.last_seen_ms < 90000);
        var connCls = isOnline ? "ok" : "err";
        if (isOnline && bridge && bridge.getLinkQuality) {
          try {
            var lq = JSON.parse(bridge.getLinkQuality(dev.id, true));
            if (lq.level === "fair" || lq.level === "poor") connCls = "warn";
          } catch (e) {}
        }
        var ago = fmtAgo(dev.last_seen_ms, lang);
        var cover = thumb
          ? '<div class="cam-cover"><span class="cam-cover-dot ' + connCls + '"><i></i></span><img src="' + thumb + '" alt=""><span class="cam-cover-time">' + esc(ago) + '</span></div>'
          : '<div class="cam-tile-empty">' + ic("camera") + '<span>' + (lang === "ru" ? "Ждём снимок" : "Waiting for snapshot") + "</span></div>";
        var devGuardChip = (state.role !== "Camera" && isOnline && dev.role !== "Console")
          ? '<button type="button" class="chip cam-guard-chip' + (dev.guard_armed ? " active" : "") + '" onclick="event.stopPropagation();NokcamUI.toggleDeviceGuard(\'' + esc(dev.id) + '\',' + (!dev.guard_armed) + ')">' +
            (dev.guard_armed ? (lang === "ru" ? "Охрана вкл" : "Armed") : (lang === "ru" ? "Снята" : "Off")) + '</button>'
          : "";
        zoneTiles.push('<div class="cam-tile' + (expanded ? " expanded" : "") + '" onclick="NokcamUI.toggleCamTile(\'' + esc(dev.id) + '\')">' +
          cover +
          '<div class="cam-tile-meta"><b>' + esc(dev.name) + '</b>' +
          '<div class="cam-tile-sub"><span class="standby-conn ' + connCls + '"><i></i>' + (isOnline ? (lang === "ru" ? "На связи" : "Online") : (lang === "ru" ? "Нет связи" : "Offline")) +
          (!thumb && ago ? ' · ' + esc(ago) : "") + "</span>" + devGuardChip + "</div></div>" + camActions + "</div>");
      }
      if (zoneTiles.length) {
        if (multiZone) {
          var disarmedZones = core.disarmed_zones || [];
          var zoneArmed = disarmedZones.indexOf(zoneName) < 0;
          var zoneToggle = (state.role !== "Camera" && bridge && bridge.setZoneGuard)
            ? '<button type="button" class="chip zone-guard-chip ' + (zoneArmed ? "active" : "") + '" onclick="NokcamUI.toggleZoneGuard(\'' + esc(zoneName) + '\',' + (!zoneArmed) + ')">' +
              (zoneArmed ? (lang === "ru" ? "Охрана вкл" : "Armed") : (lang === "ru" ? "Снята" : "Disarmed")) + '</button>'
            : "";
          zonesHtml += '<div class="zone-label">' + esc(zoneName) + zoneToggle + '</div>';
        }
        zonesHtml += '<div class="cam-grid">' + zoneTiles.join("") + "</div>";
      }
    }
    var totalTiles = order.reduce(function (acc, zn) { return acc + groups[zn].length; }, 0);
    if (totalTiles > 1 && state.role !== "Camera") {
      html += '<div class="multiview-bar"><span class="muted">' + (lang === "ru" ? "Мультивью · " : "Multiview · ") + totalTiles + '</span>' +
        '<button type="button" class="chip" onclick="NokcamUI.refreshCovers()">' + ic("refresh", true) + ' ' + (lang === "ru" ? "Обновить кадры" : "Refresh frames") + '</button></div>';
    }
    return html + zonesHtml;
  }

  function openPairSheet() {
    var lang = state.lang;
    var qr = null;
    try { qr = bridge && bridge.getPairingQr ? JSON.parse(bridge.getPairingQr()) : null; } catch (e) {}
    var qrBlock = qr && qr.ok
      ? '<p class="muted">' + (lang === "ru" ? "Отсканируйте этот код камерой второго телефона в приложении nokcam (или введите код вручную)." : "Scan this code from the second phone in nokcam.") + '</p>' +
        '<img class="qr-img" src="' + qr.png + '" alt="QR"><div class="pair-code">' + esc(qr.code) + '</div><p class="muted" style="text-align:center">' + esc(qr.ip) + '</p>' +
        '<p class="muted" style="text-align:center">' + (qr.p2pOk
          ? (lang === "ru" ? "В одной сети — напрямую; в разных — через зашифрованный P2P-канал без сервера." : "Direct on LAN; encrypted P2P across networks.")
          : (lang === "ru" ? "Локальная сеть готова; удалённый P2P-канал сейчас недоступен." : "LAN ready; remote P2P unavailable right now.")) + '</p>'
      : '<p class="muted">' + (lang === "ru" ? "QR доступен в приложении на устройстве." : "QR is available in the device app.") + '</p>';
    NK.openSheet('<h2>' + ic("camera", true) + " " + (lang === "ru" ? "Добавить камеру" : "Add camera") + '</h2>' +
      '<div class="chips"><button class="chip ' + (state.pairTab !== "join" ? "active" : "") + '" onclick="NokcamUI.setPairTab(\'host\')">' + (lang === "ru" ? "Показать QR" : "Show QR") + '</button>' +
      '<button class="chip ' + (state.pairTab === "join" ? "active" : "") + '" onclick="NokcamUI.setPairTab(\'join\')">' + (lang === "ru" ? "Подключиться к системе" : "Join system") + "</button></div>" +
      (state.pairTab === "join"
        ? '<button class="btn" onclick="NokcamUI.scanQr()">' + ic("camera", true) + (lang === "ru" ? "Сканировать QR-код" : "Scan QR code") + '</button>' +
          (state.pairBusy ? '<p class="muted" style="text-align:center;margin-top:10px"><span class="spinner"></span> ' + (lang === "ru" ? "Подключаемся… Через мобильную сеть это может занять до 15 секунд." : "Connecting… Over mobile data this can take up to 15 seconds.") + '</p>' : "") +
          '<button class="btn ghost" style="min-height:34px;font-size:13px" onclick="NokcamUI.togglePairManual()">' + (state.pairManual ? (lang === "ru" ? "Скрыть ручной ввод" : "Hide manual entry") : (lang === "ru" ? "Ввести код вручную" : "Enter code manually")) + '</button>' +
          (state.pairManual
            ? '<label class="field-label">' + (lang === "ru" ? "Адрес хаба (пусто — поиск в Wi-Fi)" : "Hub IP (empty — find on Wi-Fi)") + '</label><input type="text" id="pairIp" placeholder="192.168.1.10" inputmode="decimal">' +
              '<label class="field-label">' + (lang === "ru" ? "Зона / группа" : "Zone / group") + '</label><input type="text" id="pairZone" placeholder="' + (lang === "ru" ? "Крыльцо, Гараж..." : "Porch, Garage...") + '" value="' + esc(state.pairZone || (lang === "ru" ? "Основная" : "Main")) + '">' +
              '<label class="field-label">' + (lang === "ru" ? "6-значный код" : "6-digit code") + '</label><input type="text" id="pairCode" maxlength="6" inputmode="numeric" placeholder="123456">' +
              '<button class="btn secondary" onclick="NokcamUI.submitManualPair()">' + (lang === "ru" ? "Подключить" : "Connect") + "</button>"
            : "") +
          '<button class="btn ghost" style="min-height:30px;font-size:12px;margin-top:4px" onclick="NokcamUI.closeSheet();NokcamUI.openHubRestoreSheet()">' + (lang === "ru" ? "Головное устройство заменено?" : "Main device replaced?") + '</button>' +
          '<div style="border-top:1px solid var(--outline-variant);margin-top:10px;padding-top:8px">' +
            '<label class="field-label">' + (lang === "ru" ? "Вход по QR-коду профиля (NOKACC1)" : "Sign in via profile QR (NOKACC1)") + '</label>' +
            '<textarea id="profileTokenInput" rows="2" style="width:100%" placeholder="NOKACC1.eyJ2IjoxLCJhY2NvdW50X2lkIjoi..."></textarea>' +
            '<select id="profileJoinPool" style="width:100%;margin-top:6px;padding:8px;border-radius:8px;background:var(--surface-container);color:var(--on-surface)">' +
              '<option value="unassigned">' + (lang === "ru" ? "Камера без объекта (в нераспределённые)" : "Camera without site (unassigned pool)") + '</option>' +
              '<option value="Console">' + (lang === "ru" ? "Пульт владельца (без камеры)" : "Owner console (no camera)") + '</option>' +
            '</select>' +
            '<button class="btn secondary sm" style="margin-top:6px" onclick="NokcamUI.submitProfileToken()">' + (lang === "ru" ? "Войти в профиль по коду" : "Join profile with token") + '</button>' +
          '</div>'
        : qrBlock) +
      '<p class="muted" style="font-size:12px;margin-top:10px">' + (lang === "ru"
        ? "Честно о P2P: при 2+ устройствах в разных сетях возможны паузы переподключения у мобильных операторов (CGNAT). Записи не теряются, а для максимальной стабильности можно поднять головной узел на своём VPS."
        : "About P2P: with 2+ devices on different networks, mobile CGNAT may cause brief reconnection pauses. Recordings stay safe; for maximum stability you can host the hub on your own VPS.") + '</p>' +
      '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (lang === "ru" ? "Закрыть" : "Close") + "</button>");
  }
  NK.openPairSheet = openPairSheet;

  window.onHubRoleChanged = function () {
    state.lastHomeStructKey = "";
    NK.toast(state.lang === "ru" ? "Головное устройство недоступно — этот телефон принял управление" : "Hub unreachable — this phone took over control");
    NK.render();
  };

  window.onLanPaired = function (res) {
    state.pairBusy = false;
    if (res && res.ok) {
      NK.closeSheet();
      state.step = "main";
      state.tab = "home";
      state.onboarded = true;
      NK.persist();
      NK.toast(state.lang === "ru" ? "Устройство подключено к системе" : "Device joined the system");
      NK.render();
    } else {
      if (state.pairTab === "join") NK.openPairSheet();
      NK.toast((res && res.error) || (state.lang === "ru" ? "Не удалось подключиться. Проверьте, что головное устройство в сети" : "Pairing failed. Check that the hub is online"));
    }
  };

  NK.homeStructureKey = function (core) {
    var alerts = core.active_alerts || [];
    var devices = (core.devices || []).filter(function (d) { return d.role !== "Console"; });
    var devSig = devices.map(function (d) {
      return d.id + ":" + (d.name || "") + ":" + (d.zone || "") + ":" + (d.online ? 1 : 0);
    }).join(",");
    return [
      state.lang, core.guard || "off", alerts.length, !!(core.last_event && !(alerts[0] && core.last_event.id === alerts[0].id)),
      devices.length, devSig, (core.disarmed_zones || []).join(","), state.expandedCam || "", !!state.torchOn, !!core.has_flash, state.dest || "",
      state.role || "", state.controlUnlockedUntil > Date.now() ? "u" : "l"
    ].join("|");
  };

  // Update only the text fields on Home without recreating the DOM containing the live MJPEG iframe.
  NK.patchHomeDynamic = function (core) {
    var lang = state.lang;
    var conn = document.querySelector(".home-top .standby-conn");
    if (conn) {
      var online = core.connection_online !== false;
      conn.className = "standby-conn " + (online ? "ok" : "warn");
      conn.innerHTML = '<i></i>' + (online ? (lang === "ru" ? "На связи" : "Online") : (lang === "ru" ? "Нет связи" : "Offline"));
    }
    var placeEl = document.querySelector(".home-top b");
    if (placeEl) placeEl.textContent = displayPlace(core.place_name, lang);    var title = document.querySelector(".hero:not(.alert) .hero-title");
    var sub = document.querySelector(".hero:not(.alert) .hero-sub");
    if (title && sub && (core.guard === "off" || core.guard === "armed")) {
      title.textContent = core.guard === "armed" ? (lang === "ru" ? "Охрана активна" : "Guard is active") : (lang === "ru" ? "Наблюдение" : "Monitoring");
      sub.textContent = core.guard === "armed"
        ? (lang === "ru" ? "Детектор и запись работают · с " : "Detector and recording on · since ") + (core.armed_since_ms ? fmtTime(core.armed_since_ms) : "")
        : (lang === "ru" ? "Камера смотрит, тревоги отключены" : "Camera is watching, alerts are off");
    }
    var localMeta = document.querySelector(".cam-tile-meta .standby-conn");
    if (localMeta && devicesCount(core) > 0) {
      localMeta.className = "standby-conn local";
      localMeta.innerHTML = '<i></i>' + (lang === "ru" ? "Это устройство" : "This device");
    }
    // Once the first local camera frame arrives, replace the tile placeholder with a live cover once.
    if (!state.rebuildingHome && !document.querySelector(".cam-cover img") && NK.getLastCamFrame && NK.getLastCamFrame()) {
      state.rebuildingHome = true;
      try {
        // Without resetting the key, render() would call patchHomeDynamic synchronously again (recursion).
        state.lastHomeStructKey = "";
        NK.render();
      } finally {
        state.rebuildingHome = false;
      }
      return;
    }
    // Compact status metrics below the camera grid: updated without recreating tiles.
    var hsWifi = document.getElementById("hsWifi");
    if (hsWifi && state.wifiText) hsWifi.textContent = state.wifiText;
    var hsStorage = document.getElementById("hsStorage");
    if (hsStorage) {
      try {
        var st = JSON.parse(bridge.getStorageInfo());
        if (st.free_bytes != null) hsStorage.textContent = (st.free_bytes / 1073741824).toFixed(1) + " " + (lang === "ru" ? "ГБ своб." : "GB free");
      } catch (e) {}
    }
    var hsP2p = document.getElementById("hsP2p");
    if (hsP2p) {
      try {
        var isHubNode = bridge.getLocalRole() !== "Camera";
        var ps = isHubNode ? JSON.parse(bridge.getP2pStatus()) : JSON.parse(bridge.getP2pClientStatus());
        hsP2p.textContent = ps.running ? (ps.mode === "hub" ? (lang === "ru" ? "Хаб активен" : "Hub active") : (lang === "ru" ? "Туннель активен" : "Tunnel active")) : (lang === "ru" ? "Ожидание" : "Idle");
      } catch (e) {}
    }
  };

  function devicesCount(core) {
    return (core.devices || []).filter(function (d) { return d.role !== "Console"; }).length;
  }

  NK.renderHome = function (core) {
    var lang = state.lang;
    var guard = core.guard || "off";
    var armed = guard === "armed";
    var since = core.armed_since_ms ? fmtTime(core.armed_since_ms) : "";
    var alerts = core.active_alerts || [];
    var place = displayPlace(core.place_name, lang);
    var last = core.last_event;

    var hasAlert = alerts.length > 0;
    var rem = Math.max(0, Math.ceil((core.arming_remaining_ms || 0) / 1000));

    var hasTgBot = (bridge && bridge.hasBotToken) ? bridge.hasBotToken() : (state.dest === "telegram");
    var tgNudgeDismissed = false;
    try { tgNudgeDismissed = localStorage.getItem("tg_nudge_dismissed") === "1"; } catch (e) {}
    var noTgWarn = (guard === "armed" && !hasTgBot && !tgNudgeDismissed)
      ? '<div class="card filled" style="background:var(--warning-container);color:var(--on-warning-container);display:flex;align-items:flex-start;gap:8px">' +
        '<p style="color:inherit;margin:0;flex:1">' +
        (lang === "ru" ? "Тревоги сохраняются только на устройстве — Telegram не подключён. " : "Alerts are stored locally only — Telegram is not connected. ") +
        '<a href="#" onclick="NokcamUI.go(\'telegram\');return false" style="color:inherit;font-weight:600">' + (lang === "ru" ? "Подключить" : "Connect") + "</a></p>" +
        '<button type="button" class="btn ghost" style="min-height:28px;padding:2px 8px;font-size:12px" onclick="NokcamUI.dismissTgNudge()" aria-label="' + (lang === "ru" ? "Не напоминать" : "Don\'t remind") + '">' + ic("x", true) + "</button></div>"
      : "";

    var bulkClear = (alerts.length > 1)
      ? '<button class="btn tonal" style="margin:0 0 8px" onclick="NokcamUI.markAllFalse()">' + ic("check", true) + (lang === "ru" ? "Закрыть все (" : "Close all (") + alerts.length + ")</button>"
      : "";

    // Single-screen home: compact status, guard panel, camera grid, and a slim last-event row.
    var lastLine = "";
    if (last && !(hasAlert && last.id === alerts[0].id)) {
      var stKey = last.status === "false_alarm" ? (lang === "ru" ? "Ложная" : "False") : last.status === "confirmed" ? (lang === "ru" ? "Подтверждена" : "Confirmed") : last.status === "expired" ? (lang === "ru" ? "Завершена сама" : "Ended by itself") : last.status === "active" ? (lang === "ru" ? "Ждёт реакции" : "Active") : (lang === "ru" ? "Закрыта" : "Closed");
      lastLine = '<button class="home-last-event" onclick="NokcamUI.tab(\'events\')">' +
        '<span class="he-dot"></span><span class="he-label">' + (lang === "ru" ? "Последнее" : "Last") + '</span>' +
        '<b>' + fmtTime(last.started_at_ms) + '</b><span class="muted">' + stKey + '</span>' + ic("chevron", true) + '</button>';
    }

    var controlBar = "";
    if (hasAlert) {
      var al = alerts[0];
      controlBar = '<div class="home-alert-banner">' +
        '<div class="hab-head"><span class="hab-icon">' + ic("alert") + '</span>' +
        '<div class="hc-text"><b>' + (lang === "ru" ? "Движение · ждёт реакции" : "Motion · needs response") + '</b>' +
        '<span>' + fmtTime(al.started_at_ms) + (al.emergency_recording ? " · " + (lang === "ru" ? "идёт запись" : "recording") : "") + '</span></div></div>' +
        '<div class="hab-actions">' +
          '<button class="btn sm" style="margin:0;min-height:40px" onclick="NokcamUI.markFalse(\'' + al.id + '\')">' + ic("check", true) + (lang === "ru" ? "Всё в порядке" : "All clear") + '</button>' +
          '<button class="btn sm secondary" style="margin:0;min-height:40px" onclick="NokcamUI.startLiveView()">' + ic("eye", true) + (lang === "ru" ? "Вживую" : "Live") + '</button>' +
          '<button class="hc-siren" style="background:rgba(255,255,255,0.25);color:inherit" title="' + t("siren") + '" onclick="NokcamUI.openSirenSheet()">' + ic("alert") + '</button>' +
        '</div>' +
        (guard !== "off" ? '<button class="btn tonal hab-disarm" style="margin:8px 0 0;width:100%;min-height:40px" onclick="NokcamUI.requestDisarm()">' + ic("shield", true) + (lang === "ru" ? "Снять охрану (все устройства)" : "Disarm all devices") + '</button>' : "") +
        (al.status !== "confirmed" ? '<button class="hab-confirm" onclick="NokcamUI.confirmAlert(\'' + al.id + '\')">' + (lang === "ru" ? "Подтвердить угрозу — непрерывная запись" : "Confirm threat — continuous recording") + '</button>' : "") +
        '</div>';
    } else if (guard === "arming") {
      controlBar = '<div class="home-arming-banner">' +
        '<div class="hab-head"><span class="hab-icon">' + ic("shield") + '</span>' +
        '<div class="hc-text"><b>' + (lang === "ru" ? "Выходите из комнаты" : "Please leave the room") + '</b>' +
        '<span>' + (lang === "ru" ? "Тревоги начнутся после отсчёта" : "Alerts start after countdown") + '</span></div>' +
        '<div class="hab-timer"><span id="countdownSec">' + rem + '</span><small>' + (lang === "ru" ? "с" : "s") + '</small></div></div>' +
        '<div class="hab-actions">' +
          '<button class="btn sm" style="margin:0;min-height:38px" onclick="NokcamUI.armNow()">' + t("arm_now") + '</button>' +
          '<button class="btn sm secondary" style="margin:0;min-height:38px" onclick="NokcamUI.cancelArm()">' + t("cancel") + '</button>' +
        '</div></div>';
    } else {
      controlBar = '<div class="home-control">' +
        '<div class="hc-status"><span class="hc-icon">' + ic(armed ? "shield" : "eye") + '</span>' +
        '<div class="hc-text"><b>' + (armed ? (lang === "ru" ? "Охрана активна" : "Armed") : (lang === "ru" ? "Наблюдение" : "Monitoring")) + '</b>' +
        '<span>' + (armed ? (lang === "ru" ? "С " : "Since ") + since : (lang === "ru" ? "Тревоги отключены" : "Alerts off")) + '</span></div></div>' +
        '<div class="hc-actions">' +
          '<button class="hc-siren" title="' + t("siren") + '" onclick="NokcamUI.openSirenSheet()">' + ic("alert") + '</button>' +
          (guard === "armed"
            ? '<button class="btn sm" style="margin:0;min-height:38px" onclick="NokcamUI.requestDisarm()">' + t("disarm") + '</button>'
            : '<button class="btn sm" style="margin:0;min-height:38px" onclick="NokcamUI.startPreFlight()">' + t("arm_60") + '</button>') +
        '</div></div>';
    }

    var quickBar = (hasAlert || guard === "arming") ? "" : '<div class="home-quick">' +
      '<button class="hq-btn" onclick="NokcamUI.takeSnapshot()">' + ic("camera") + '<span>' + (lang === "ru" ? "Снимок" : "Snap") + '</span></button>' +
      '<button class="hq-btn" onclick="NokcamUI.startLiveView()">' + ic("eye") + '<span>' + (lang === "ru" ? "Вживую" : "Live") + '</span></button>' +
      (core.has_flash ? '<button class="hq-btn' + (state.torchOn ? " active" : "") + '" onclick="NokcamUI.toggleTorch()">' + ic("bolt") + '<span>' + (lang === "ru" ? "Свет" : "Torch") + '</span></button>' : "") +
      '<button class="hq-btn" onclick="NokcamUI.openPairSheet()">' + ic("plus") + '<span>' + (lang === "ru" ? "Добавить" : "Add") + '</span></button>' +
      (guard === "armed" ? '<button class="hq-btn" onclick="NokcamUI.lockScreen()">' + ic("lock") + '<span>' + (lang === "ru" ? "Блок" : "Lock") + '</span></button>' : "") +
      '</div>';

    var showCamCard = true;
    var camArea = showCamCard
      ? '<div class="home-cam-area">' + cameraGridHtml(core) +
        '<div class="home-sys-strip">' +
          '<div class="hs-item"><span class="hs-k">' + (lang === "ru" ? "Сеть" : "Network") + '</span><b id="hsWifi">' + esc(state.wifiText || "…") + '</b></div>' +
          '<div class="hs-item"><span class="hs-k">' + (lang === "ru" ? "Память" : "Storage") + '</span><b id="hsStorage">…</b></div>' +
          '<div class="hs-item"><span class="hs-k">P2P</span><b id="hsP2p">…</b></div>' +
        '</div></div>'
      : "";

    var readiness = state.guardReadiness;
    var readinessBar = "";
    if (readiness && readiness.ok === false && readiness.text) {
      var isBlocking = readiness.blocking && readiness.blocking.length > 0;
      readinessBar = '<div class="home-readiness' + (isBlocking ? " blocking" : "") + '" onclick="NokcamUI.openSettings()" style="cursor:pointer">' +
        ic("alert", true) + '<span>' + esc(readiness.text) + '</span></div>';
    }

    return '<div class="home-screen">' +
      '<div class="home-top"><button type="button" onclick="NokcamUI.openSitesSheet()" style="background:none;border:0;padding:0;color:inherit;font:inherit;font-weight:inherit;display:inline-flex;align-items:center;gap:4px;min-width:0;text-align:left"><b>' + esc(place) + '</b>' + ic("chevron", true) + '</button>' +
      '<span class="standby-conn ' + (core.connection_online !== false ? "ok" : "warn") + '"><i></i>' +
      (core.connection_online !== false ? (lang === "ru" ? "На связи" : "Online") : (lang === "ru" ? "Нет связи" : "Offline")) + "</span></div>" +
      noTgWarn + bulkClear + readinessBar + controlBar + quickBar + camArea +
      (!hasAlert ? lastLine : "") +
      '</div>';
  };

  NK.thumbFor = function (e) {
    var src = e.snapshot && bridge && bridge.getSnapshotThumb ? bridge.getSnapshotThumb(e.snapshot) : "";
    return src ? '<img class="thumb" src="' + src + '" alt="">' : '<div class="thumb-empty">' + ic("camera") + "</div>";
  };

  NK.renderEvents = function (core) {
    var lang = state.lang;
    var events = core.recent_events || [];
    var weekAgo = Date.now() - 7 * 86400 * 1000;
    var week = events.filter(function (e) { return e.started_at_ms >= weekAgo; });
    var falseN = week.filter(function (e) { return e.status === "false_alarm"; }).length;
    var confN = week.filter(function (e) { return e.status === "confirmed"; }).length;
    var f = state.eventFilter;
    var filtered = events.filter(function (e) {
      if (f === "confirmed") return e.status === "confirmed";
      if (f === "false") return e.status === "false_alarm";
      if (f === "active") return e.status === "active";
      return true;
    });

    var summary = week.length === 0
      ? '<p style="margin:0"><b>' + (lang === "ru" ? "За последние 7 дней:" : "Last 7 days:") + '</b> ' + (lang === "ru" ? "тревог не было — всё спокойно." : "no alarms — all calm.") + "</p>"
      : '<p style="margin:0"><b>' + (lang === "ru" ? "За последние 7 дней:" : "Last 7 days:") + '</b> ' + (lang === "ru" ? "тревог" : "alarms") + ": <b>" + week.length + "</b> · " + (lang === "ru" ? "ложных" : "false") + ": <b>" + falseN + "</b> · " + (lang === "ru" ? "подтверждено" : "confirmed") + ": <b>" + confN + "</b></p>";

    var chips = [["all", lang === "ru" ? "Все" : "All"], ["confirmed", lang === "ru" ? "Подтверждённые" : "Confirmed"], ["active", lang === "ru" ? "Ждут реакции" : "Unanswered"], ["false", lang === "ru" ? "Ложные" : "False"]]
      .map(function (c) { return '<button class="chip ' + (f === c[0] ? "active" : "") + '" onclick="NokcamUI.setFilter(\'' + c[0] + '\')">' + c[1] + "</button>"; }).join("");

    var limit = state.eventLimit || 30;
    var pageItems = filtered.slice(0, limit);
    var list = filtered.length === 0
      ? '<p class="muted" style="margin:8px 0 0">' + (lang === "ru" ? "Под выбранный фильтр ничего не попало." : "Nothing matches this filter.") + "</p>"
      : pageItems.map(function (e) {
          var st = e.status === "false_alarm" ? '<span class="status-pill sp-muted">' + (lang === "ru" ? "Ложная" : "False") + "</span>"
            : e.status === "confirmed" ? '<span class="status-pill sp-ok">' + (lang === "ru" ? "Подтверждена" : "Confirmed") + "</span>"
            : e.status === "expired" ? '<span class="status-pill sp-muted">' + (lang === "ru" ? "Завершена сама" : "Ended by itself") + "</span>"
            : e.status === "active" ? '<span class="status-pill sp-warn">' + (lang === "ru" ? "Ждёт реакции" : "Active") + "</span>"
            : '<span class="status-pill sp-muted">' + (lang === "ru" ? "Закрыта" : "Closed") + "</span>";
          var kindLabels = lang === "ru"
            ? { motion: "Движение", dark_light_on: "Свет в темноте", dark_light_spot: "Луч света в темноте", night_sound: "Резкий звук ночью", filtered_motion: "Отфильтровано: только свет", tamper_impact: "Удар устройства", tamper_freefall: "Падение устройства", tamper_moved: "Перемещение устройства" }
            : { motion: "Motion", dark_light_on: "Light in the dark", dark_light_spot: "Moving light spot", night_sound: "Loud night sound", filtered_motion: "Filtered: lighting only", tamper_impact: "Device impact", tamper_freefall: "Device falling", tamper_moved: "Device moved" };
          var kindLabel = kindLabels[e.kind] || e.kind || (lang === "ru" ? "Движение" : "Motion");
          return '<div class="row event-row" style="cursor:pointer" onclick="NokcamUI.openEvent(\'' + e.id + '\')">' +
            '<div class="event-row-inner">' + NK.thumbFor(e) +
            '<div><b style="font-variant-numeric:tabular-nums">' + fmtTime(e.started_at_ms) + ' · ' + kindLabel + '</b><div style="margin-top:4px">' + st + '</div></div></div>' +
            ic("chevron", true) + "</div>";
        }).join("") + (filtered.length > limit
          ? '<button class="btn secondary" style="margin-top:8px" onclick="NokcamUI.moreEvents()">' +
            (lang === "ru" ? "Показать ещё (" : "Show more (") + (filtered.length - limit) + ")</button>"
          : "");

    var activeCount = (core.active_alerts || []).length;
    var bulkBtn = activeCount > 0
      ? '<button class="btn tonal" style="margin:0 0 12px" onclick="NokcamUI.markAllFalse()">' + ic("check", true) + (lang === "ru" ? "Закрыть все ждущие (" : "Close all unanswered (") + activeCount + ")</button>"
      : "";

    return '<h1 style="margin:0 0 10px">' + t("nav_events") + '</h1><div class="card filled">' + summary + "</div>" +
      '<div class="chips event-filters">' + chips + "</div>" + bulkBtn +
      '<div class="card">' + list + "</div>";
  };

  NK.renderZones = function () {
    var lang = state.lang;
    var draft = state.zoneDraft || "0".repeat(144);
    var count = draft.split("1").length - 1;
    var cells = "";
    for (var i = 0; i < 144; i++) {
      var m = draft.charAt(i) === "1";
      cells += '<div data-cell="' + i + '" class="' + (m ? "cell-mask" : "") + '" onpointerdown="NokcamUI.zonePaint(' + i + ',event)" onpointerenter="NokcamUI.zoneDrag(' + i + ')"></div>';
    }
    return '<div class="card"><h1>' + (lang === "ru" ? "Зоны «не следить»" : "Ignored zones") + '</h1>' +
      "<p>" + (lang === "ru" ? "Нажмите или проведите пальцем по клеткам с окном или вентилятором. Янтарные клетки вспыхивают при движении." : "Tap or drag across windows or fans. Amber cells flash on motion.") + "</p>" +
      '<div class="preview-wrap"><img id="camFrame" alt=""><div class="preview-placeholder" id="previewPh">' + (lang === "ru" ? "Камера подключается…" : "Connecting…") + '</div><div class="grid interactive" id="motionGrid">' + cells + "</div></div>" +
      '<div class="legend"><span><i class="swatch" style="background:rgba(79,131,255,0.75)"></i>' + (lang === "ru" ? "Не следить" : "Ignored") + '</span><span><i class="swatch" style="background:rgba(255,190,60,0.85)"></i>' + (lang === "ru" ? "Движение сейчас" : "Motion now") + "</span></div>" +
      '<p class="muted">' + (lang === "ru" ? "Закрыто клеток: " : "Masked cells: ") + "<b>" + count + "</b> / 144</p>" +
      '<button class="btn" onclick="NokcamUI.saveZones()">' + t("save") + '</button>' +
      '<button class="btn secondary" onclick="NokcamUI.closeZones()">' + t("cancel") + "</button></div>";
  };

  NK.renderStandby = function (core) {
    var lang = state.lang;
    var alerts = core.active_alerts || [];
    var online = core.connection_online !== false;
    var pending = core.pending_telegram_count || 0;
    var connText = !bridge ? "Режим браузера"
      : online ? (lang === "ru" ? "На связи" : "Online")
      : (lang === "ru" ? "Нет связи · пишем локально" : "Offline · recording locally");
    var alertStrip = alerts.length > 0
      ? '<div class="standby-alert">' + ic("alert") + '<span>' +
        (lang === "ru" ? "Движение · ждёт реакции (" : "Motion · awaiting response (") + alerts.length + ")</span></div>"
      : "";
    var recHtml = core.recording
      ? '<div class="standby-rec">● REC ' + fmtElapsed(Date.now() - (core.recording_since_ms || Date.now())) + "</div>"
      : "";
    return '<div class="standby-screen" onclick="NokcamUI.unlockScreen()">' +
      '<div class="standby-top"><span class="standby-place">' + esc(core.place_name || state.place) + '</span>' +
      '<span class="standby-conn ' + (online ? "ok" : "warn") + '"><i></i>' + connText + (pending > 0 ? " (" + pending + ")" : "") + "</span></div>" +
      '<div class="standby-center">' + alertStrip +
      '<div class="standby-shield">' + ic("shield") + '</div>' +
      '<div class="standby-title">' + (lang === "ru" ? "Охрана активна" : "Guard is active") + '</div>' +
      '<div class="standby-sub">' + (core.armed_since_ms ? (lang === "ru" ? "с " : "since ") + fmtTime(core.armed_since_ms) : "") + '</div>' +
      recHtml + "</div>" +
      '<div class="standby-hint">' + ic("lock", true) + "<span>" + (lang === "ru" ? "Коснитесь экрана для управления" : "Tap to unlock controls") + "</span></div>" +
      "</div>";
  };

  NK.openPinSheet = function (err) {
    var lang = state.lang;
    NK.openSheet('<h2>' + ic("lock", true) + " " + (lang === "ru" ? "Введите PIN владельца" : "Enter owner PIN") + '</h2>' +
      '<input type="password" id="pinSheetInput" inputmode="numeric" maxlength="4" placeholder="••••" autocomplete="off">' +
      (err ? '<p class="danger-text" style="font-size:13px;margin-top:6px">' + esc(err) + "</p>" : "") +
      '<button class="btn" onclick="NokcamUI.submitPin()">' + (state.unlockIntent === "disarm" ? t("disarm") : t("unlock")) + '</button>' +
      '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + "</button>");
    var inp = document.getElementById("pinSheetInput");
    if (inp) inp.focus();
  };

  window.onUnlockResult = function (res) {
    if (res.result === "unlocked") {
      // Actual PIN presence is confirmed by the native pin_set on the next refreshCore.
      if (state.core) state.pinSet = state.core.pin_set !== false;
      state.controlUnlockedUntil = Date.now() + 120000;
      NK.closeSheet();
      NK.render();
    } else if (res.result === "wrong") {
      NK.openPinSheet(res.pause_ms > 0 ? (state.lang === "ru" ? "Неверный PIN. Пауза " : "Wrong PIN. Wait ") + Math.ceil(res.pause_ms / 1000) + " " + (state.lang === "ru" ? "с" : "s") : (state.lang === "ru" ? "Неверный PIN" : "Wrong PIN"));
    } else if (res.result === "wait") {
      NK.openPinSheet((state.lang === "ru" ? "Подождите " : "Wait ") + Math.ceil(res.remaining_ms / 1000) + " " + (state.lang === "ru" ? "с" : "s"));
    }
  };
})();
