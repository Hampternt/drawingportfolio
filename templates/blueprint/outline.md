{#- What an AI reads: one plan after another, each in the format of outlineMd()
    in docs/design/blueprint-planner/canvas/Plan.dc.html. Every line is computed
    in src/blueprint_doc.rs::outline(), the same Outline the HTML outline draws.
    Plain text: Askama does not escape a .md template, so `Vec<Post>` stays so.
    Line breaks here are the output's line breaks. -#}
{%- for p in plans -%}
{%- if !loop.first %}
{% endif -%}
# {{ p.project }} / {{ p.name }} · rev {{ p.rev }}
{{ p.outline.summary.md_line() }}
{% for g in p.outline.graphs %}
## {{ g.md_title }}
{% for n in g.nodes -%}
- {{ n.md }}
{% endfor -%}
{% endfor %}
## problems
{% if p.outline.problems.is_empty() -%}
- none
{% endif -%}
{% for x in p.outline.problems -%}
- {{ x }}
{% endfor -%}
{%- endfor -%}
