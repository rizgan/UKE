import unittest

from uke_wikipedia.markdown import html_to_clean_markdown

class WikipediaTableTests(unittest.TestCase):
    def test_recovers_nested_fact_table_without_footer_or_menu(self):
        html = """<div class="mw-parser-output"><p>Body of the article.</p>
        <div role="navigation" class="navbox"><table class="navbox-inner">
        <tr><th class="navbox-title"><div class="navbar">edit</div>Survey results</th></tr>
        <tr><td class="navbox-list"><table><tr><th>Station</th><th>Depth</th></tr>
        <tr><td><a>North</a></td><td>380 metres</td></tr>
        <tr><td>South</td><td>420 metres</td></tr></table></td></tr></table></div>
        <div class="navbox"><table><tr><th>Related pages</th></tr>
        <tr><td><a>Unrelated menu link</a></td></tr></table></div></div>"""
        result = html_to_clean_markdown(html, title="Fieldwork")
        assert result.count("North | 380 metres") == 1
        assert "South | 420 metres" in result and "Station | Depth" in result
        assert "Survey results" in result
        assert "Unrelated menu link" not in result and "edit" not in result
        assert result.startswith("# Fieldwork\n\nBody of the article.")

    def test_table_units_keep_superscripts_without_reference_markers(self):
        html = """<div class="navbox"><table><caption>Survey</caption>
        <tr><th>Parcel</th><th>Area (km<sup>2</sup>)</th></tr>
        <tr><th>A</th><td>12<sup class="reference">[a]</sup></td></tr>
        <tr><th>B</th><td>14</td></tr></table></div>"""
        result = html_to_clean_markdown(html, title="Example")
        assert "Area (km 2 )" in result or "Area (km2)" in result or "Area (km²)" in result
        assert "[a]" not in result and "A | 12" in result

    def test_ordinary_table_and_navigation_links_are_not_duplicated_as_data(self):
        html = """<div class="mw-parser-output"><table>
        <tr><th>Depot</th><th>Trains</th></tr>
        <tr><td>Central</td><td>12</td></tr></table>
        <div class="navbox"><table><tr><th>Places</th><th>People</th></tr>
        <tr><td><a>East</a></td><td><a>Ada</a></td></tr>
        <tr><td><a>West</a></td><td><a>George</a></td></tr>
        </table></div></div>"""
        result = html_to_clean_markdown(html, title="Example")
        self.assertEqual(result.count("Central | 12"), 1)
        self.assertNotIn("George", result)
