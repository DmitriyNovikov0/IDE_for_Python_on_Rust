; Code inside <script> and <style>, colored by the javascript and css packages.
; A script with type="text/template" or "text/html" holds markup, not code.

((script_element
  (start_tag) @_tag
  (raw_text) @injection.content)
 (#not-match? @_tag "template|text/html|json")
 (#set! injection.language "javascript"))

((script_element
  (start_tag) @_tag
  (raw_text) @injection.content)
 (#match? @_tag "json")
 (#set! injection.language "json"))

((style_element
  (raw_text) @injection.content)
 (#set! injection.language "css"))
