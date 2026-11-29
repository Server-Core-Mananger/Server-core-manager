/* SCM 网页面板 · 文件浏览器交互：单选、多选、下载/编辑/压缩/解压 */
(function () {
    function selectedRow() {
        return document.querySelector('tr.wac-selected');
    }

    function syncBulk() {
        var boxes = document.querySelectorAll('input.wac-rowcheck:checked');
        var paths = [];
        for (var i = 0; i < boxes.length; i++) { paths.push(boxes[i].value); }
        var hidden = document.querySelectorAll('input.wac-paths');
        for (var j = 0; j < hidden.length; j++) { hidden[j].value = paths.join('\n'); }
        var labels = document.querySelectorAll('.wac-selcount');
        for (var k = 0; k < labels.length; k++) { labels[k].textContent = '已选 ' + paths.length + ' 项'; }
    }

    document.addEventListener('click', function (e) {
        var tr = e.target && e.target.closest ? e.target.closest('tr[data-wac-path]') : null;
        if (!tr) { return; }
        if (e.target.closest('a, button, input, form, label')) { return; }

        var rows = document.querySelectorAll('tr.wac-selected');
        for (var i = 0; i < rows.length; i++) { rows[i].classList.remove('wac-selected'); }
        tr.classList.add('wac-selected');

        var path = tr.getAttribute('data-wac-path') || '';
        var targets = document.querySelectorAll('input.wac-target');
        for (var j = 0; j < targets.length; j++) { targets[j].value = path; }

        var name = tr.getAttribute('data-wac-name') || '';
        var labels = document.querySelectorAll('.wac-selname:not(.wac-selcount)');
        for (var k = 0; k < labels.length; k++) { labels[k].textContent = name || '未选择'; }
    });

    document.addEventListener('change', function (e) {
        if (e.target && e.target.classList && e.target.classList.contains('wac-rowcheck')) {
            var tr = e.target.closest('tr');
            if (tr) { tr.classList.toggle('wac-selected', e.target.checked); }
            syncBulk();
        }
    });

    function needRow() {
        var tr = selectedRow();
        if (!tr) { alert('先在列表里选中一行'); }
        return tr;
    }

    window.wacDownload = function () {
        var tr = needRow();
        if (!tr) { return; }
        window.location = '/api/download?path=' + encodeURIComponent(tr.getAttribute('data-wac-path'));
    };

    window.wacEdit = function () {
        var tr = needRow();
        if (!tr) { return; }
        if (tr.getAttribute('data-wac-isdir') === 'true') { alert('文件夹不能当作文本编辑'); return; }
        var dir = tr.getAttribute('data-wac-dir') || '';
        var path = tr.getAttribute('data-wac-path') || '';
        window.location = '/pages/Files?path=' + encodeURIComponent(dir) + '&edit=' + encodeURIComponent(path);
    };

    window.wacZip = function () {
        var tr = needRow();
        if (!tr) { return; }
        var form = document.createElement('form');
        form.method = 'post';
        form.action = '/api/fileop';
        form.style.display = 'none';
        form.innerHTML = '<input name="op" value="zip"><input name="dir"><input name="path">';
        form.elements['dir'].value = tr.getAttribute('data-wac-dir') || '';
        form.elements['path'].value = tr.getAttribute('data-wac-path') || '';
        document.body.appendChild(form);
        form.submit();
    };

    window.wacUnzip = function () {
        var tr = needRow();
        if (!tr) { return; }
        var path = tr.getAttribute('data-wac-path') || '';
        if (!/\.zip$/i.test(path)) { alert('请选中一个 .zip 压缩包'); return; }
        var form = document.createElement('form');
        form.method = 'post';
        form.action = '/api/fileop';
        form.style.display = 'none';
        form.innerHTML = '<input name="op" value="unzip"><input name="dir"><input name="path">';
        form.elements['dir'].value = tr.getAttribute('data-wac-dir') || '';
        form.elements['path'].value = path;
        document.body.appendChild(form);
        form.submit();
    };

    syncBulk();

    // ---------------- WAC 列表增强：行选择 + 筛选 + 命令条 ----------------
    function selectRow(tr) {
        var rows = document.querySelectorAll('tr.wac-selected');
        for (var i = 0; i < rows.length; i++) { rows[i].classList.remove('wac-selected'); }
        tr.classList.add('wac-selected');

        var btns = document.querySelectorAll('.wac-needsel');
        for (var b = 0; b < btns.length; b++) { btns[b].removeAttribute('disabled'); }
        var labels = document.querySelectorAll('.wac-actname');
        var name = tr.getAttribute('data-wac-name') || tr.getAttribute('data-wac-arg') || '';
        for (var k = 0; k < labels.length; k++) { labels[k].textContent = name ? ('已选择：' + name) : '未选择'; }
    }

    document.addEventListener('click', function (e) {
        var tr = e.target && e.target.closest ? e.target.closest('tr[data-wac-arg]') : null;
        if (!tr) { return; }
        if (e.target.closest('a, button, input, form, label')) { return; }
        selectRow(tr);
    });

    window.wacAct = function (op, arg, confirmMsg) {
        var tr = document.querySelector('tr.wac-selected[data-wac-arg]');
        if (!tr) { alert('先在列表里选中一行'); return; }
        if (confirmMsg && !confirm(confirmMsg)) { return; }
        var f = document.createElement('form');
        f.method = 'post';
        f.action = '/api/act';
        f.style.display = 'none';
        var a1 = tr.getAttribute('data-wac-arg') || '';
        var a2 = arg || tr.getAttribute('data-wac-arg2') || '';
        f.innerHTML = '<input name="op"><input name="a1"><input name="a2"><input name="back">';
        f.elements['op'].value = op;
        f.elements['a1'].value = a1;
        f.elements['a2'].value = a2;
        f.elements['back'].value = window.location.pathname + window.location.search;
        document.body.appendChild(f);
        f.submit();
    };

    window.wacUninst = function () {
        var tr = document.querySelector('tr.wac-selected[data-wac-arg]');
        if (!tr) { alert('先在列表里选中一个程序'); return; }
        window.location = '/pages/Apps?uninst=' + encodeURIComponent(tr.getAttribute('data-wac-arg'));
    };

    document.addEventListener('input', function (e) {
        if (!e.target || !e.target.classList || !e.target.classList.contains('wac-filter')) { return; }
        var wrap = e.target.closest('.wac-tablewrap');
        if (!wrap) { return; }
        var q = (e.target.value || '').toLowerCase();
        var rows = wrap.querySelectorAll('tbody tr');
        for (var i = 0; i < rows.length; i++) {
            rows[i].style.display = (!q || rows[i].textContent.toLowerCase().indexOf(q) >= 0) ? '' : 'none';
        }
    });

    // 状态着色（表格是异步加载的，定时补一次，幂等）
    function paintStatus() {
        var cells = document.querySelectorAll('table tbody td');
        for (var i = 0; i < cells.length; i++) {
            var td = cells[i];
            if (td.children.length > 0) { continue; }
            var t = (td.textContent || '').trim();
            if (t === 'Running') { td.classList.add('wac-st-run'); }
            else if (t === 'Stopped' || t === '已停止') { td.classList.add('wac-st-stop'); }
        }
    }
    setInterval(paintStatus, 1500);
})();
