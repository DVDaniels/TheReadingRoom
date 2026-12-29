<?php
/**
 * Plugin Name:       The Reading Room readers
 * Plugin URI:        https://readingroomapp.com/lists/readers/
 * Description:       Keeps the "Fellow readers" blogroll for The Reading Room: people who read with the app add their blog from it, you approve each one, and the approved list is published at readingroomapp.com/lists/readers. Stores only what people choose to show (name, blog, feed, one line, topics). No IP addresses are kept.
 * Version:           1.0.1
 * Requires at least: 6.2
 * Requires PHP:      7.4
 * Author:            David Daniels
 * Author URI:        https://readingroomapp.com/
 * License:           GPL-2.0-or-later
 * License URI:       https://www.gnu.org/licenses/gpl-2.0.html
 * Text Domain:       the-reading-room-readers
 */

defined( 'ABSPATH' ) || exit;

define( 'TRR_READERS_VERSION', '1.0.1' );
define( 'TRR_READERS_TOPICS', array( 'Books', 'Design', 'Family', 'Faith', 'Food', 'Gardens', 'Music', 'Photos', 'Tech', 'Travel', 'Weeknotes', 'Writing' ) );
define( 'TRR_READERS_PER_HOUR', 5 ); // sign-ups from one connection in an hour

/* ------------------------------------------------------------------------------------------------
 * Storage: one private post type. post_title = name, post_status 'pending' (waiting for you) or
 * 'publish' (on the list). Meta: site, feed, line, topics, key (a hash of the secret the app keeps so
 * the person can change or remove their own entry), host (to keep one entry per site).
 * ------------------------------------------------------------------------------------------------ */

add_action( 'init', function () {
	register_post_type( 'trr_reader', array(
		'label'           => 'Fellow readers',
		'labels'          => array( 'name' => 'Fellow readers', 'singular_name' => 'Reader', 'menu_name' => 'Fellow readers' ),
		'public'          => false,
		'show_ui'         => true,
		'show_in_menu'    => true,
		'menu_icon'       => 'dashicons-groups',
		'supports'        => array( 'title' ),
		'capability_type' => 'post',
		'capabilities'    => array( 'create_posts' => 'do_not_allow' ), // people join from the app
		'map_meta_cap'    => true,
		'show_in_rest'    => false,
	) );
} );

function trr_readers_host( $url ) {
	$h = strtolower( (string) wp_parse_url( $url, PHP_URL_HOST ) );
	return preg_replace( '/^www\./', '', $h );
}

/** A public web address, or ''. No local or private addresses. */
function trr_readers_url( $raw ) {
	$raw = trim( (string) $raw );
	if ( '' === $raw ) {
		return '';
	}
	if ( ! preg_match( '#^https?://#i', $raw ) ) {
		$raw = 'https://' . $raw;
	}
	$url  = esc_url_raw( $raw, array( 'http', 'https' ) );
	$host = trr_readers_host( $url );
	if ( '' === $url || '' === $host || false === strpos( $host, '.' ) || 'localhost' === $host ) {
		return '';
	}
	if ( filter_var( $host, FILTER_VALIDATE_IP ) ) {
		return '';
	}
	return wp_http_validate_url( $url ) ? $url : '';
}

function trr_readers_clip( $s, $n ) {
	$s = trim( preg_replace( '/\s+/u', ' ', wp_strip_all_tags( (string) $s ) ) );
	return function_exists( 'mb_substr' ) ? mb_substr( $s, 0, $n ) : substr( $s, 0, $n );
}

function trr_readers_topics( $list ) {
	$out = array();
	foreach ( (array) $list as $t ) {
		$t = trr_readers_clip( $t, 20 );
		foreach ( TRR_READERS_TOPICS as $ok ) {
			if ( 0 === strcasecmp( $ok, $t ) && ! in_array( $ok, $out, true ) ) {
				$out[] = $ok;
			}
		}
	}
	return array_slice( $out, 0, 3 );
}

/** Find a site's feed from its home page: <link rel="alternate"> to RSS or Atom, else /feed/. '' if the site doesn't answer. */
function trr_readers_find_feed( $site ) {
	$r = wp_safe_remote_get( $site, array( 'timeout' => 10, 'redirection' => 3, 'limit_response_size' => 512000, 'user-agent' => 'The Reading Room readers list (+https://readingroomapp.com/lists/readers/)' ) );
	if ( is_wp_error( $r ) || wp_remote_retrieve_response_code( $r ) >= 400 ) {
		return '';
	}
	$html = wp_remote_retrieve_body( $r );
	if ( preg_match_all( '#<link\b[^>]*>#i', $html, $m ) ) {
		foreach ( $m[0] as $tag ) {
			if ( preg_match( '#rel=["\']?alternate#i', $tag ) && preg_match( '#type=["\']?application/(rss|atom)\+xml#i', $tag ) && preg_match( '#href=["\']([^"\']+)#i', $tag, $h ) ) {
				$href = html_entity_decode( $h[1] );
				if ( 0 === strpos( $href, '//' ) ) {
					$href = 'https:' . $href;
				} elseif ( ! preg_match( '#^https?://#i', $href ) ) {
					$href = rtrim( $site, '/' ) . '/' . ltrim( $href, '/' );
				}
				$u = trr_readers_url( $href );
				if ( $u && false === stripos( $u, 'comments' ) ) {
					return $u;
				}
			}
		}
	}
	return trailingslashit( $site ) . 'feed/';
}

function trr_readers_entry( $p, $admin = false ) {
	$e = array(
		'name'   => $p->post_title,
		'site'   => get_post_meta( $p->ID, 'trr_site', true ),
		'feed'   => get_post_meta( $p->ID, 'trr_feed', true ),
		'line'   => get_post_meta( $p->ID, 'trr_line', true ),
		'topics' => array_values( (array) get_post_meta( $p->ID, 'trr_topics', true ) ),
		'joined' => get_post_time( 'c', true, $p ),
	);
	if ( $admin ) {
		$e['id']     = $p->ID;
		$e['status'] = 'publish' === $p->post_status ? 'listed' : 'waiting';
	}
	return $e;
}

function trr_readers_find_by_host( $host ) {
	$q = get_posts( array( 'post_type' => 'trr_reader', 'post_status' => array( 'pending', 'publish' ), 'meta_key' => 'trr_host', 'meta_value' => $host, 'numberposts' => 1, 'fields' => 'ids' ) ); // phpcs:ignore WordPress.DB.SlowDBQuery
	return $q ? (int) $q[0] : 0;
}

/** The person's own entry, if the key they hold matches. */
function trr_readers_own( WP_REST_Request $req ) {
	$id = (int) $req['id'];
	$p  = get_post( $id );
	$k  = (string) $req->get_param( 'key' );
	if ( ! $p || 'trr_reader' !== $p->post_type || '' === $k || ! hash_equals( (string) get_post_meta( $id, 'trr_key', true ), hash( 'sha256', $k ) ) ) {
		return new WP_Error( 'trr_not_found', 'That entry isn’t on the list any more.', array( 'status' => 404 ) );
	}
	return $p;
}

/** At most a few sign-ups an hour from one connection. Only a salted hash is kept, for an hour. */
function trr_readers_slow_down() {
	$ip = isset( $_SERVER['REMOTE_ADDR'] ) ? sanitize_text_field( wp_unslash( $_SERVER['REMOTE_ADDR'] ) ) : '';
	$k  = 'trr_readers_' . substr( hash_hmac( 'sha256', $ip . gmdate( 'YmdH' ), wp_salt( 'nonce' ) ), 0, 20 );
	$n  = (int) get_transient( $k );
	if ( $n >= TRR_READERS_PER_HOUR ) {
		return true;
	}
	set_transient( $k, $n + 1, HOUR_IN_SECONDS );
	return false;
}

function trr_readers_fields( WP_REST_Request $req, &$err ) {
	$name = trr_readers_clip( $req->get_param( 'name' ), 60 );
	$line = trr_readers_clip( $req->get_param( 'line' ), 90 );
	if ( '' === $name ) {
		$err = 'Add your name.';
	}
	return array( $name, $line, trr_readers_topics( $req->get_param( 'topics' ) ) );
}

/* ------------------------------------------------------------------------------------------------
 * REST: /wp-json/reading-room/v1/readers…
 *   GET  readers                     the list (public), newest first
 *   POST readers/join                add a blog; it waits for you. Answers { id, key, status }
 *   GET  readers/<id>?key=…          their own entry and whether it's waiting or listed
 *   POST readers/<id>/edit  {key,…}  change name, line, topics
 *   POST readers/<id>/leave {key}    remove it for good
 *   GET  readers/waiting             (you) entries waiting for you
 *   POST readers/<id>/approve        (you) put it on the list
 *   POST readers/<id>/remove         (you) turn it down, or take it off the list
 * ------------------------------------------------------------------------------------------------ */

add_action( 'rest_api_init', function () {
	$ns    = 'reading-room/v1';
	$admin = function () {
		return current_user_can( 'manage_options' );
	};
	register_rest_route( $ns, '/readers', array(
		'methods'             => 'GET',
		'permission_callback' => '__return_true',
		'callback'            => function () {
			$posts = get_posts( array( 'post_type' => 'trr_reader', 'post_status' => 'publish', 'numberposts' => 2000, 'orderby' => 'date', 'order' => 'DESC' ) );
			$r     = rest_ensure_response( array( 'readers' => array_map( 'trr_readers_entry', $posts ), 'updated' => gmdate( 'c' ) ) );
			$r->header( 'Cache-Control', 'public, max-age=300' );
			return $r;
		},
	) );
	register_rest_route( $ns, '/readers/join', array(
		'methods'             => 'POST',
		'permission_callback' => '__return_true',
		'callback'            => function ( WP_REST_Request $req ) {
			if ( trr_readers_slow_down() ) {
				return new WP_Error( 'trr_slow', 'Too many sign-ups from here. Try again in an hour.', array( 'status' => 429 ) );
			}
			$site = trr_readers_url( $req->get_param( 'site' ) );
			if ( '' === $site ) {
				return new WP_Error( 'trr_site', 'That doesn’t look like a blog’s address.', array( 'status' => 400 ) );
			}
			$err = '';
			list( $name, $line, $topics ) = trr_readers_fields( $req, $err );
			if ( $err ) {
				return new WP_Error( 'trr_name', $err, array( 'status' => 400 ) );
			}
			$host = trr_readers_host( $site );
			if ( trr_readers_find_by_host( $host ) ) {
				return new WP_Error( 'trr_taken', 'That blog is already on the list, or waiting to be added.', array( 'status' => 409 ) );
			}
			$feed = trr_readers_url( $req->get_param( 'feed' ) );
			if ( '' === $feed || trr_readers_host( $feed ) !== $host ) {
				$feed = trr_readers_find_feed( $site );
				if ( '' === $feed ) {
					return new WP_Error( 'trr_down', 'Couldn’t open that blog. Check the address.', array( 'status' => 400 ) );
				}
			}
			$key = wp_generate_password( 40, false );
			$id  = wp_insert_post( array( 'post_type' => 'trr_reader', 'post_status' => 'pending', 'post_title' => $name ), true );
			if ( is_wp_error( $id ) ) {
				return $id;
			}
			update_post_meta( $id, 'trr_site', $site );
			update_post_meta( $id, 'trr_host', $host );
			update_post_meta( $id, 'trr_feed', $feed );
			update_post_meta( $id, 'trr_line', $line );
			update_post_meta( $id, 'trr_topics', $topics );
			update_post_meta( $id, 'trr_key', hash( 'sha256', $key ) );
			if ( get_option( 'trr_readers_mail', 1 ) ) {
				wp_mail( get_option( 'admin_email' ), 'Fellow readers: ' . $name . ' wants to join', $name . "\n" . $site . "\n" . $line . "\n\nApprove it in The Reading Room (Discover › Fellow readers), or here: " . admin_url( 'edit.php?post_status=pending&post_type=trr_reader' ) );
			}
			return array( 'id' => $id, 'key' => $key, 'status' => 'waiting', 'feed' => $feed );
		},
	) );
	register_rest_route( $ns, '/readers/waiting', array(
		'methods'             => 'GET',
		'permission_callback' => $admin,
		'callback'            => function () {
			$posts = get_posts( array( 'post_type' => 'trr_reader', 'post_status' => 'pending', 'numberposts' => 200, 'orderby' => 'date', 'order' => 'ASC' ) );
			return array_map( function ( $p ) {
				return trr_readers_entry( $p, true );
			}, $posts );
		},
	) );
	register_rest_route( $ns, '/readers/(?P<id>\d+)', array(
		'methods'             => 'GET',
		'permission_callback' => '__return_true',
		'callback'            => function ( WP_REST_Request $req ) {
			$p = trr_readers_own( $req );
			return is_wp_error( $p ) ? $p : trr_readers_entry( $p, true );
		},
	) );
	register_rest_route( $ns, '/readers/(?P<id>\d+)/edit', array(
		'methods'             => 'POST',
		'permission_callback' => '__return_true',
		'callback'            => function ( WP_REST_Request $req ) {
			$p = trr_readers_own( $req );
			if ( is_wp_error( $p ) ) {
				return $p;
			}
			$err = '';
			list( $name, $line, $topics ) = trr_readers_fields( $req, $err );
			if ( $err ) {
				return new WP_Error( 'trr_name', $err, array( 'status' => 400 ) );
			}
			wp_update_post( array( 'ID' => $p->ID, 'post_title' => $name ) );
			update_post_meta( $p->ID, 'trr_line', $line );
			update_post_meta( $p->ID, 'trr_topics', $topics );
			return trr_readers_entry( get_post( $p->ID ), true );
		},
	) );
	register_rest_route( $ns, '/readers/(?P<id>\d+)/leave', array(
		'methods'             => 'POST',
		'permission_callback' => '__return_true',
		'callback'            => function ( WP_REST_Request $req ) {
			$p = trr_readers_own( $req );
			if ( is_wp_error( $p ) ) {
				return $p;
			}
			wp_delete_post( $p->ID, true ); // gone for good, not to the trash
			return array( 'status' => 'gone' );
		},
	) );
	register_rest_route( $ns, '/readers/(?P<id>\d+)/approve', array(
		'methods'             => 'POST',
		'permission_callback' => $admin,
		'callback'            => function ( WP_REST_Request $req ) {
			$p = get_post( (int) $req['id'] );
			if ( ! $p || 'trr_reader' !== $p->post_type ) {
				return new WP_Error( 'trr_not_found', 'That entry is gone.', array( 'status' => 404 ) );
			}
			wp_update_post( array( 'ID' => $p->ID, 'post_status' => 'publish' ) );
			return trr_readers_entry( get_post( $p->ID ), true );
		},
	) );
	register_rest_route( $ns, '/readers/(?P<id>\d+)/remove', array(
		'methods'             => 'POST',
		'permission_callback' => $admin,
		'callback'            => function ( WP_REST_Request $req ) {
			$p = get_post( (int) $req['id'] );
			if ( $p && 'trr_reader' === $p->post_type ) {
				wp_delete_post( $p->ID, true );
			}
			return array( 'status' => 'gone' );
		},
	) );
} );

/* Show the blog and line in the admin list, so approving there works too. */
add_filter( 'manage_trr_reader_posts_columns', function ( $c ) {
	return array( 'cb' => $c['cb'], 'title' => 'Name', 'trr_site' => 'Blog', 'trr_line' => 'About', 'date' => 'Date' );
} );
add_action( 'manage_trr_reader_posts_custom_column', function ( $col, $id ) {
	if ( 'trr_site' === $col ) {
		$s = get_post_meta( $id, 'trr_site', true );
		echo '<a href="' . esc_url( $s ) . '" target="_blank" rel="noopener">' . esc_html( trr_readers_host( $s ) ) . '</a>';
	} elseif ( 'trr_line' === $col ) {
		echo esc_html( get_post_meta( $id, 'trr_line', true ) );
	}
}, 10, 2 );

/* Same sign-in hand-off as the stats plugin: some hosts drop the Authorization header (IONOS among them). */
add_filter( 'determine_current_user', function ( $user ) {
	if ( ! empty( $_SERVER['PHP_AUTH_USER'] ) || empty( $_SERVER['HTTP_X_READING_ROOM_AUTH'] ) ) {
		return $user;
	}
	$h = sanitize_text_field( wp_unslash( $_SERVER['HTTP_X_READING_ROOM_AUTH'] ) );
	if ( 0 === stripos( $h, 'Basic ' ) ) {
		$pair = base64_decode( substr( $h, 6 ), true ); // phpcs:ignore WordPress.PHP.DiscouragedPHPFunctions.obfuscation_base64_decode
		if ( $pair && false !== strpos( $pair, ':' ) ) {
			list( $u, $p ) = explode( ':', $pair, 2 );
			$_SERVER['PHP_AUTH_USER'] = $u;
			$_SERVER['PHP_AUTH_PW']   = $p;
		}
	}
	return $user;
}, 5 );

/* ------------------------------------------------------------------------------------------------
 * On the site, like comments: a count bubble on Fellow readers in the wp-admin menu and in the
 * toolbar while someone is waiting, and Approve / Not a fit links on each waiting entry.
 * ------------------------------------------------------------------------------------------------ */

function trr_readers_waiting_count() {
	$c = wp_count_posts( 'trr_reader' );
	return isset( $c->pending ) ? (int) $c->pending : 0;
}

add_action( 'admin_menu', function () {
	global $menu;
	$n = trr_readers_waiting_count();
	if ( ! $n || ! current_user_can( 'manage_options' ) ) {
		return;
	}
	foreach ( (array) $menu as $i => $item ) {
		if ( isset( $item[2] ) && 'edit.php?post_type=trr_reader' === $item[2] ) {
			$menu[ $i ][0] .= ' <span class="awaiting-mod count-' . $n . '"><span class="pending-count">' . number_format_i18n( $n ) . '</span></span>'; // phpcs:ignore WordPress.WP.GlobalVariablesOverride
		}
	}
}, 99 );

add_action( 'admin_bar_menu', function ( $bar ) {
	if ( ! current_user_can( 'manage_options' ) ) {
		return;
	}
	$n = trr_readers_waiting_count();
	if ( ! $n ) {
		return;
	}
	$bar->add_node( array(
		'id'    => 'trr-readers',
		'title' => '<span class="ab-icon dashicons dashicons-groups" style="top:2px"></span><span class="ab-label">' . number_format_i18n( $n ) . '</span>',
		'href'  => admin_url( 'edit.php?post_status=pending&post_type=trr_reader' ),
		'meta'  => array( 'title' => sprintf( _n( '%d reader waiting to join Fellow readers', '%d readers waiting to join Fellow readers', $n, 'the-reading-room-readers' ), $n ) ),
	) );
}, 70 );

add_filter( 'post_row_actions', function ( $actions, $post ) {
	if ( 'trr_reader' !== $post->post_type || ! current_user_can( 'manage_options' ) ) {
		return $actions;
	}
	$go  = function ( $what ) use ( $post ) {
		return wp_nonce_url( admin_url( 'admin-post.php?action=trr_reader_' . $what . '&id=' . $post->ID ), 'trr_reader_' . $what . '_' . $post->ID );
	};
	$out = array();
	if ( 'pending' === $post->post_status ) {
		$out['trr_approve'] = '<a href="' . esc_url( $go( 'approve' ) ) . '">Approve</a>';
		$out['trr_remove']  = '<a href="' . esc_url( $go( 'remove' ) ) . '" style="color:#b32d2e">Not a fit</a>';
	} else {
		$out['trr_remove'] = '<a href="' . esc_url( $go( 'remove' ) ) . '" style="color:#b32d2e">Take off the list</a>';
	}
	$site = get_post_meta( $post->ID, 'trr_site', true );
	if ( $site ) {
		$out['trr_visit'] = '<a href="' . esc_url( $site ) . '" target="_blank" rel="noopener">Visit blog</a>';
	}
	return $out;
}, 10, 2 );

foreach ( array( 'approve', 'remove' ) as $trr_what ) {
	add_action( 'admin_post_trr_reader_' . $trr_what, function () use ( $trr_what ) {
		$id = isset( $_GET['id'] ) ? absint( $_GET['id'] ) : 0;
		check_admin_referer( 'trr_reader_' . $trr_what . '_' . $id );
		$p = get_post( $id );
		if ( ! current_user_can( 'manage_options' ) || ! $p || 'trr_reader' !== $p->post_type ) {
			wp_die( 'That entry is gone.' );
		}
		if ( 'approve' === $trr_what ) {
			wp_update_post( array( 'ID' => $id, 'post_status' => 'publish' ) );
		} else {
			wp_delete_post( $id, true );
		}
		wp_safe_redirect( admin_url( 'edit.php?post_type=trr_reader' ) );
		exit;
	} );
}
