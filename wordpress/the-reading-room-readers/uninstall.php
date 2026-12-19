<?php
// Deleting the plugin removes every entry it kept, waiting or listed.
defined( 'WP_UNINSTALL_PLUGIN' ) || exit;

foreach ( get_posts( array( 'post_type' => 'trr_reader', 'post_status' => 'any', 'numberposts' => -1, 'fields' => 'ids' ) ) as $trr_reader_id ) {
	wp_delete_post( $trr_reader_id, true );
}
delete_option( 'trr_readers_mail' );
