//! A caller that stands still, as a sleeping Mac does, loses its connections
//! itself: the member that ran the command is not to blame.
use super::*;

#[test]
fn a_loss_while_the_caller_stood_still_is_not_the_members() {
    let (alpha, bravo) = fleet();
    let repo = repository();
    let mut child = spawn(
        &alpha,
        &repo.root,
        &[
            "--member",
            "bravo",
            "--",
            "/bin/sh",
            "-c",
            "echo $$; exec sleep 60",
        ],
        &[],
    );
    let (pid, _rest) = first_line(&mut child);
    let pid: i32 = pid.parse().unwrap();
    let caller = [alpha.service_pid() as i32, child.id() as i32];
    let signal = |signal| {
        for process in caller {
            // SAFETY: kill has no memory-safety preconditions.
            assert_eq!(unsafe { libc::kill(process, signal) }, 0);
        }
    };
    signal(libc::SIGSTOP);
    until(
        "the member to give up on its silent caller",
        crate::processes::WAIT,
        || !alive(pid),
    );
    signal(libc::SIGCONT);
    let output = child.wait_with_output().unwrap();
    let failure = envelope(&output);
    assert_eq!(failure["error"]["code"], "connection_lost", "{failure}");
    let record = explain(&alpha, failure["error"]["run_id"].as_str().unwrap());
    let trouble = &record["placed"]["lost_while"];
    assert_eq!(trouble["kind"], "stalled", "{record}");
    // The member waits ten seconds before it gives up.
    assert!(trouble["for_ms"].as_u64().unwrap() >= 5_000, "{record}");
    drop(bravo);
}
