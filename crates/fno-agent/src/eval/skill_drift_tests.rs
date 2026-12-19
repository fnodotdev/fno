use super::*;
use crate::lead_checkin::Reading;

#[test]
fn fold_names_the_stale_carried_body_and_lines_render_the_remedy() {
    let dir = tempfile::tempdir().unwrap();
    let skills = dir.path().join("skills");
    std::fs::create_dir_all(skills.join("review")).unwrap();
    std::fs::create_dir_all(skills.join("lead")).unwrap();
    std::fs::write(
            skills.join("review").join("SKILL.md"),
            "---\nname: review\ndescription: \"Retired spelling of review.\"\n---\n`review` is the retired spelling of `review`, kept for one release. Run the Skill tool with `fno:review` and the same arguments now.\n",
        )
        .unwrap();
    let lead_body = "Team mail delivers live between beats. Read the team doc before you act.";
    std::fs::write(
        skills.join("lead").join("SKILL.md"),
        format!("---\nname: lead\ndescription: \"Beats.\"\n---\n{lead_body}\n"),
    )
    .unwrap();

    // A stale carried body: the head names steps the on-disk stub body
    // no longer carries.
    let review_carried = format!(
            "Base directory for this skill: {}\n\nTeam mail delivers live between beats.\n\nLift the mail hold first, every beat.\n\n[... skill content truncated for compaction; use Read on the skill path if you need the full text]",
            skills.join("review").display()
        );
    let lead_head = &lead_body[..lead_body.find(" Read").unwrap()];
    // A fresh carried body: the truncated head still matches the file.
    let lead_carried = format!(
            "Base directory for this skill: {}\n\n{lead_head}\n\n[... skill content truncated for compaction; use Read on the skill path if you need the full text]",
            skills.join("lead").display()
        );
    let rows = [
        json!({"type":"user", "timestamp":"2026-09-30T00:30:00Z",
        "attachment":{"type":"invoked_skills","skills":[
            {"name":"fno:old","content":format!("Base directory for this skill: {}\n\nOld text.", skills.join("gone").display())}
        ]}}),
        json!({"type":"user", "timestamp":"2026-09-30T01:35:00Z",
        "attachment":{"type":"invoked_skills","skills":[
            {"name":"bundled:loop","content":"# /loop - schedule a recurring or self-paced prompt"},
            {"name":"fno:review","content":review_carried},
            {"name":"fno:lead","content":lead_carried},
            {"name":"fno:other","content":format!("Base directory for this skill: {}\n\nOld body.", skills.join("other").display())}
        ]}}),
        json!({"type":"assistant","isSidechain":false,"message":{"role":"assistant","content":[
            {"type":"tool_use","name":"Skill","input":{"skill":"fno:other"}}
        ]}}),
    ];
    let transcript = dir.path().join("t.jsonl");
    let body = rows
        .iter()
        .map(|r| r.to_string())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&transcript, body).unwrap();
    let raw = std::fs::read_to_string(&transcript).unwrap();

    let folded = fold(&raw).unwrap();
    assert_eq!(folded["compacted_at"], json!("2026-09-30T01:35:00Z"));
    assert_eq!(folded["carried"], json!(2));
    assert_eq!(
        folded["stale"],
        json!([{
            "name": "fno:review",
            "file": skills.join("review").join("SKILL.md").display().to_string(),
            "reason": "text drift",
        }])
    );

    let rendered = lines(&[Reading::took("skill_drift", folded)]);
    assert_eq!(
            rendered,
            vec![
                format!(
                    "skill drift: fno:review text carried since the 2026-09-30T01:35:00Z compaction no longer matches {}",
                    skills.join("review").join("SKILL.md").display()
                ),
                "  remedy: run the Skill tool with fno:review again before you act on its steps; a step you remember from it may be retired.".to_string(),
            ]
        );

    assert_eq!(
            lines(&[Reading::took(
                "skill_drift",
                json!({"compacted_at":"2026-09-30T01:35:00Z","carried":2,"stale":[]})
            )]),
            vec!["skill drift: none (2 skill bodies carried since 2026-09-30T01:35:00Z match their files)".to_string()]
        );
    assert_eq!(
        lines(&[Reading::took(
            "skill_drift",
            json!({"compacted_at":null,"carried":0,"stale":[]})
        )]),
        vec!["skill drift: none (no compaction in this session)".to_string()]
    );
    assert_eq!(
        lines(&[Reading::failed(
            "skill_drift",
            "transcript unreadable".into()
        )]),
        vec!["READER FAILED skill_drift: transcript unreadable".to_string()]
    );
    assert!(lines(&[]).is_empty());

    // A harness with no invoked_skills mechanism names why, never a zero.
    assert_eq!(
        lines(&[Reading::took(
            "skill_drift",
            unmeasured_json("codex carries no invoked_skills attachments")
        )]),
        vec!["skill drift: unmeasured (codex carries no invoked_skills attachments)".to_string()]
    );
}
