# SPDX-License-Identifier: GPL-3.0-or-later
"""Raye Update speaks Spanish, German, Brazilian Portuguese and Italian
too: the console words of the install at start-up, the Raye kernel
step, and the notification that updates are ready."""
import re
import string
from xml.etree import ElementTree

import pytest

from conftest import ru
from test_notify import SCRIPT, run_notify

LANGUAGES = ["fr", "es", "de", "pt", "it", "hu", "ru", "uk"]


def fields(text):
    return sorted(f for _, f, _, _ in string.Formatter().parse(text) if f)


@pytest.mark.parametrize("table", ["TEXT_WORDS", "KERNEL_WORDS"])
@pytest.mark.parametrize("lang", LANGUAGES)
def test_every_message_in_every_language(table, lang):
    words = getattr(ru, table)
    assert lang in words, f"{table} has no {lang}"
    assert words[lang].keys() == words["en"].keys()
    for key, english in words["en"].items():
        text = words[lang][key]
        assert fields(text) == fields(english), f"{table}[{lang}][{key}] placeholders"
        assert text != english


@pytest.mark.parametrize("line, lang", [('LANG="es_ES.UTF-8"', "es"), ("LANG=de_DE.UTF-8", "de"),
                                        ('LANG="pt_BR.UTF-8"', "pt"), ("LANG=it_IT.UTF-8", "it"),
                                        ("LANG=hu_HU.UTF-8", "hu"), ("LANG=ru_RU.UTF-8", "ru"),
                                        ("LANG=uk_UA.UTF-8", "uk"), ("LANG=ja_JP.UTF-8", "en")])
def test_the_console_follows_the_system_language(tmp_path, line, lang):
    f = tmp_path / "locale"
    f.write_text(line + "\n")
    assert ru.system_language([str(f)]) == lang


READY_1 = {"state": "ready", "ready_id": "m1", "updates": 1}
READY_3 = {"state": "ready", "ready_id": "m3", "updates": 3}
EXPECTED = {
    "es_ES.UTF-8": ("1 actualización descargada", "3 actualizaciones descargadas", "Reiniciar ahora"),
    "de_DE.UTF-8": ("1 Update heruntergeladen", "3 Updates heruntergeladen", "Jetzt neu starten"),
    "pt_BR.UTF-8": ("1 atualização baixada", "3 atualizações baixadas", "Reiniciar agora"),
    "it_IT.UTF-8": ("1 aggiornamento scaricato", "3 aggiornamenti scaricati", "Riavvia ora"),
    "hu_HU.UTF-8": ("1 frissítés letöltve", "3 frissítés letöltve", "Újraindítás most"),
    "ru_RU.UTF-8": ("Загружено 1 обновление", "Загружено 3 обновления", "Перезагрузить сейчас"),
    "uk_UA.UTF-8": ("Завантажено 1 оновлення", "Завантажено 3 оновлення", "Перезавантажити зараз"),
}


@pytest.mark.parametrize("lang", sorted(EXPECTED))
def test_the_notification_speaks_the_language(tmp_path, lang):
    one, several, button = EXPECTED[lang]
    (tmp_path / "a").mkdir()
    (tmp_path / "b").mkdir()
    out = run_notify(tmp_path / "a", READY_1, lang=lang)
    assert one in out and button in out
    assert "Restart now" not in out
    out = run_notify(tmp_path / "b", READY_3, lang=lang)
    assert several in out


def test_the_session_language_wins_over_the_formats(tmp_path):
    # Settings writes the display language to LANGUAGE ("de:en_US"); LANG
    # is the formats, which can be another country's
    out = run_notify(tmp_path, READY_1, lang="fr_FR.UTF-8", language="de:en_US")
    assert "1 Update heruntergeladen" in out


def test_every_notice_has_every_language():
    script = SCRIPT.read_text(encoding="utf-8")
    blocks = re.findall(r'^( *)case "\$lang" in\n(.*?)^\1esac$', script, re.M | re.S)
    assert len(blocks) == 4
    for indent, block in blocks:
        parts = re.split(r"^%s    (\w\w|)\*\)" % indent, block, flags=re.M)
        arms = dict(zip(parts[1::2], parts[2::2]))
        assert set(arms) >= set(LANGUAGES) | {""}
        english = set(re.findall(r"\b(\w+)=", arms[""]))
        for lang in LANGUAGES:
            assert set(re.findall(r"\b(\w+)=", arms[lang])) >= english, lang


@pytest.mark.parametrize("lang, count, words", [
    ("ru_RU.UTF-8", 21, "Загружено 21 обновление"), ("ru_RU.UTF-8", 22, "Загружено 22 обновления"),
    ("ru_RU.UTF-8", 11, "Загружено 11 обновлений"), ("ru_RU.UTF-8", 5, "Загружено 5 обновлений"),
    ("uk_UA.UTF-8", 31, "Завантажено 31 оновлення"), ("uk_UA.UTF-8", 14, "Завантажено 14 оновлень")])
def test_russian_and_ukrainian_plurals(tmp_path, lang, count, words):
    out = run_notify(tmp_path, {"state": "ready", "ready_id": "p", "updates": count}, lang=lang)
    assert words in out


@pytest.mark.parametrize("path", sorted((SCRIPT.parent.parent / "data").glob("*.policy")), ids=lambda p: p.name)
def test_admin_prompts(path):
    for action in ElementTree.parse(path).getroot().iter("action"):
        for tag in ("description", "message"):
            have = {e.get("{http://www.w3.org/XML/1998/namespace}lang") for e in action.findall(tag)}
            missing = {None, "de", "es", "fr", "hu", "it", "pt_BR", "ru", "uk"} - have
            assert not missing, f"{action.get('id')} {tag}: {missing}"
